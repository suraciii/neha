// What one action is doing and how it ended, read on the client from the
// event's own arguments and output. The Space remains the authority for the
// record's summary and result cue; this lightweight copy gives the live row
// the same human reading before `run_show` answers, and follows the same
// safety rules: typed text and coordinates never enter a summary, and a
// sensitive MCP argument never feeds a fallback.

import { type MessageKey, t } from "@/shared/i18n";
import {
  APP_ACTION_KINDS,
  BROWSER_ACTION_KINDS,
  clippedText,
  intentText,
  localizeAppActionFallback,
  oneLine,
  SCREEN_ACTION_KINDS,
  screenKindChain,
} from "@/shared/lib/chat";
import { WEB_FETCH_TOOL, WEB_SEARCH_TOOL, webSearchSourcesFromOutput } from "@/shared/lib/tools";

export {
  clippedText,
  hidesInternalAppSummary,
  isAppDefaultSummary,
  isFreeIntentSummary,
  normalizeFreeIntent,
} from "@/shared/lib/chat";

// The longest general summary.
const MAX_SUMMARY_CHARS = 180;
// The longest first line of a `shell` command.
const SHELL_SUMMARY_CHARS = 80;
// The longest file path shown as a summary.
const FILE_PATH_CHARS = 120;
// The longest MCP argument value kept inside a summary.
const MCP_VALUE_CHARS = 60;
// The longest fallback scalar an MCP summary may show.
const MCP_FALLBACK_MAX_CHARS = 120;
// The longest URL a `web_fetch` summary shows.
const WEB_URL_SUMMARY_CHARS = 120;
// The longest process session id read from a `process_start` output.
const MAX_PROCESS_SESSION_CHARS = 128;

// The broad built-in tools whose model intent phrase is the `summary`
// argument. `process_start` reuses its own `label` field instead.
const BROAD_SUMMARY_TOOLS = new Set([
  "shell",
  "screen_act",
  "run_skill_script",
  "app_windows",
  "app_observe",
  "app_act",
  "browser_act",
]);

// The argument keys an MCP call may carry its display phrase in, in priority
// order. The list mirrors the Space's own `MCP_ARGUMENT_KEYS`.
const MCP_ARGUMENT_KEYS = ["query", "q", "keyword", "search", "url", "path", "title", "name"];

// The fragments that make an MCP argument key sensitive, mirrored from the
// Space's own rule.
const SENSITIVE_ARGUMENT_KEY_PARTS = [
  "secret",
  "password",
  "passwd",
  "token",
  "apikey",
  "api_key",
  "api-key",
  "authorization",
  "auth",
  "credential",
  "cookie",
  "private",
  "bearer",
  "signature",
];
const SENSITIVE_ARGUMENT_KEY_SUFFIXES = ["_key", "-key"];

// The neutral sentences a withheld Vault result carries. They are not a
// listing or a command's output and never yield a result cue.
const VAULT_WITHHELD_SUCCESS = "the action ran, but its output was withheld";
const VAULT_WITHHELD_FAILURE = "the action failed, and its output was withheld";

// The catalog key of each `screen_act` kind's deterministic English label.
const SCREEN_ACTION_KEYS: Record<string, MessageKey> = {
  left_click: "chat.activity.screen.leftClick",
  double_click: "chat.activity.screen.doubleClick",
  triple_click: "chat.activity.screen.tripleClick",
  right_click: "chat.activity.screen.rightClick",
  mouse_move: "chat.activity.screen.mouseMove",
  left_click_drag: "chat.activity.screen.drag",
  left_mouse_down: "chat.activity.screen.press",
  left_mouse_up: "chat.activity.screen.release",
  type: "chat.activity.screen.type",
  type_secret: "chat.activity.screen.typeSecret",
  key: "chat.activity.screen.key",
  scroll: "chat.activity.screen.scroll",
  cursor_position: "chat.activity.screen.cursorPosition",
  wait: "chat.activity.screen.wait",
};

// The English label the Space writes for each known screen kind, mapped back
// to the catalog key. A model-authored intent never matches this map as a
// whole chain, so its words stay untouched.
const SCREEN_LABEL_KEYS = new Map<string, MessageKey>(
  Object.entries(SCREEN_ACTION_KINDS).flatMap(([kind, label]) => {
    const key = SCREEN_ACTION_KEYS[kind];
    return key === undefined ? [] : ([[label, key]] as [string, MessageKey][]);
  }),
);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Localizes a known English `screen_act` kind chain, the deterministic fallback
 * the Space and the client write when no model intent exists. A model-authored
 * phrase, an unknown token, or another tool's summary comes back untouched.
 */
export function localizeScreenActFallback(
  tool: string,
  summary: string | null | undefined,
  external = false,
): string | null {
  if (summary === null || summary === undefined) return null;
  if (external || tool !== "screen_act") return summary;
  const kinds = screenKindChain(summary);
  if (kinds === null) return summary;
  return kinds
    .map((kind) => {
      if (kind === "…") return kind;
      const key = SCREEN_LABEL_KEYS.get(kind);
      return key === undefined ? kind : t(key);
    })
    .join(" → ");
}

/**
 * Localizes the deterministic app/browser action-kind chain the Space writes
 * (`click → type`, `Google Chrome · click → type`) and the safe default
 * phrases for the app-control tools. A model-authored phrase, an unknown
 * token, or another tool's summary comes back untouched.
 */
export function localizeAppActFallback(
  tool: string,
  summary: string | null | undefined,
  external = false,
): string | null {
  return localizeAppActionFallback(tool, summary, external);
}

/**
 * Localizes any deterministic action-kind fallback: the screen chain for
 * `screen_act`, and the app/browser chains for the app tools. Everything else
 * stays as written.
 */
export function localizeActionFallback(
  tool: string,
  summary: string | null | undefined,
  external = false,
): string | null {
  if (summary === null || summary === undefined) return null;
  if (external) return summary;
  if (tool === "screen_act") return localizeScreenActFallback(tool, summary, external);
  return localizeAppActionFallback(tool, summary, external);
}

/**
 * Localizes the deterministic result cues the Space and the client write in
 * English (`exit 1`, `12 entries`, `3 computers`, `2 bots`). Unknown formats
 * pass through trimmed, and the extractors themselves stay locale-neutral.
 */
export function localizeResultHint(hint: string | null | undefined): string | null {
  if (typeof hint !== "string") return null;
  const value = hint.trim();
  if (value === "") return null;
  const exit = /^exit (-?\d+)$/.exec(value);
  if (exit?.[1] !== undefined) return t("chat.activity.hint.exit", { code: Number(exit[1]) });
  const entries = /^(\d+) entr(?:y|ies)$/.exec(value);
  if (entries?.[1] !== undefined) {
    const count = Number(entries[1]);
    return t(count === 1 ? "chat.activity.hint.entries.one" : "chat.activity.hint.entries", {
      count,
    });
  }
  const computers = /^(\d+) computers?$/.exec(value);
  if (computers?.[1] !== undefined) {
    const count = Number(computers[1]);
    return t(count === 1 ? "chat.activity.hint.computers.one" : "chat.activity.hint.computers", {
      count,
    });
  }
  const bots = /^(\d+) bots?$/.exec(value);
  if (bots?.[1] !== undefined) {
    const count = Number(bots[1]);
    return t(count === 1 ? "chat.activity.hint.bots.one" : "chat.activity.hint.bots", { count });
  }
  const sessions = /^(\d+) sessions?$/.exec(value);
  if (sessions?.[1] !== undefined) {
    const count = Number(sessions[1]);
    return t(count === 1 ? "chat.activity.hint.sessions.one" : "chat.activity.hint.sessions", {
      count,
    });
  }
  const sources = /^(\d+) sources?$/.exec(value);
  if (sources?.[1] !== undefined) {
    const count = Number(sources[1]);
    return t(count === 1 ? "chat.activity.hint.sources.one" : "chat.activity.hint.sources", {
      count,
    });
  }
  return value;
}

function argumentString(argumentsValue: Record<string, unknown>, key: string): string | null {
  const value = argumentsValue[key];
  return typeof value === "string" ? value : null;
}

function filePathSummary(path: string | null): string | null {
  if (path === null) return null;
  const trimmed = path.trim();
  if (trimmed === "") return null;
  return clippedText(oneLine(trimmed), FILE_PATH_CHARS);
}

function singleLineSummary(value: string | null): string | null {
  if (value === null) return null;
  const trimmed = value.trim();
  if (trimmed === "") return null;
  return clippedText(oneLine(trimmed), MAX_SUMMARY_CHARS);
}

// Returns the last non-empty path component of either separator family.
function pathBasename(path: string): string | null {
  const trimmed = path.trim().replace(/[/\\]+$/, "");
  const parts = trimmed.split(/[/\\]/).filter((part) => part !== "");
  return parts.at(-1) ?? null;
}

function transferSummary(fromPath: string | null, toPath: string | null): string | null {
  const from = fromPath === null ? null : pathBasename(fromPath);
  const to = toPath === null ? null : pathBasename(toPath);
  let text: string;
  if (from !== null && to !== null) text = `${from} → ${to}`;
  else if (from !== null) text = from;
  else if (to !== null) text = to;
  else return null;
  return clippedText(oneLine(text), MAX_SUMMARY_CHARS);
}

function skillScriptSummary(skill: string | null, script: string | null): string | null {
  const skillName = skill?.trim() ?? "";
  const scriptName = script?.trim() ?? "";
  let text: string;
  if (skillName !== "" && scriptName !== "") text = `${skillName} / ${scriptName}`;
  else if (skillName !== "") text = skillName;
  else if (scriptName !== "") text = scriptName;
  else return null;
  return clippedText(oneLine(text), MAX_SUMMARY_CHARS);
}

// Summarizes a `shell` call by its first non-empty command line.
function shellSummary(command: string | null): string | null {
  if (command === null) return null;
  const line = command
    .split(/\r?\n/)
    .find((candidate) => candidate.trim() !== "")
    ?.trim();
  if (line === undefined || line === "") return null;
  return clippedText(oneLine(line), SHELL_SUMMARY_CHARS);
}

// Summarizes a `screen_act` batch by the kinds of its first actions; the
// coordinates and typed text never enter the summary.
function screenActSummary(argumentsValue: Record<string, unknown>): string | null {
  const actions = argumentsValue.actions;
  if (!Array.isArray(actions) || actions.length === 0) return null;
  const kinds = actions.map((action) =>
    isRecord(action) && typeof action.kind === "string" ? action.kind : "",
  );
  const parts: string[] = [];
  for (const kind of kinds.slice(0, 3)) {
    const trimmed = kind.trim();
    if (trimmed === "") continue;
    parts.push(SCREEN_ACTION_KINDS[trimmed] ?? trimmed);
  }
  if ((kinds[3] ?? "").trim() !== "") parts.push("…");
  if (parts.length === 0) return null;
  return clippedText(oneLine(parts.join(" → ")), MAX_SUMMARY_CHARS);
}

// Summarizes an `app_act` or `browser_act` batch by its first action kinds;
// targets, typed text, coordinates, and Vault entry names never enter the
// summary.
function actionKindsSummary(
  argumentsValue: Record<string, unknown>,
  kinds: Record<string, string>,
): string | null {
  const actions = argumentsValue.actions;
  if (!Array.isArray(actions) || actions.length === 0) return null;
  const raw = actions
    .slice(0, 4)
    .map((action) =>
      isRecord(action) && typeof action.kind === "string" ? action.kind.trim() : "",
    );
  const parts: string[] = [];
  for (const kind of raw.slice(0, 3)) {
    if (kind === "") continue;
    parts.push(kinds[kind] ?? kind);
  }
  if (parts.length === 0) return null;
  if ((raw[3] ?? "") !== "") parts.push("…");
  return clippedText(oneLine(parts.join(" → ")), MAX_SUMMARY_CHARS);
}

function sensitiveArgumentKey(key: string): boolean {
  const lower = key.toLowerCase();
  return (
    lower === "key" ||
    SENSITIVE_ARGUMENT_KEY_SUFFIXES.some((suffix) => lower.endsWith(suffix)) ||
    SENSITIVE_ARGUMENT_KEY_PARTS.some((part) => lower.includes(part))
  );
}

function scalarText(value: unknown): string | null {
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return null;
}

// Extracts the most descriptive non-sensitive scalar argument of an MCP call:
// the semantic keys first, then the first short non-sensitive scalar.
function mcpArgument(argumentsValue: Record<string, unknown>): string | null {
  for (const key of MCP_ARGUMENT_KEYS) {
    const value = scalarText(argumentsValue[key]);
    if (value === null) continue;
    const trimmed = value.trim();
    if (trimmed !== "") return trimmed;
  }
  for (const [key, value] of Object.entries(argumentsValue)) {
    if (sensitiveArgumentKey(key)) continue;
    const text = scalarText(value);
    if (text === null) continue;
    if (Array.from(text).length > MCP_FALLBACK_MAX_CHARS) continue;
    const trimmed = text.trim();
    if (trimmed !== "") return trimmed;
  }
  return null;
}

function mcpSummary(tool: string, argumentsValue: Record<string, unknown>): string | null {
  const value = mcpArgument(argumentsValue);
  if (value === null) return null;
  // The client knows the server's identifier, which is machine data, so it
  // names the tool and its argument instead; a `run_show` answer later carries
  // the Space's authoritative server name.
  const text = `${oneLine(tool)} · ${clippedText(oneLine(value), MCP_VALUE_CHARS)}`;
  return clippedText(oneLine(text), MAX_SUMMARY_CHARS);
}

/**
 * Extracts the trimmed session identifier a complete `process_start` JSON
 * output names, or `null` when the output is not JSON, withheld, blank, or
 * overlong.
 */
export function processSessionFromOutput(output: string | null | undefined): string | null {
  if (typeof output !== "string") return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(output);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || typeof parsed.session !== "string") return null;
  const session = parsed.session.trim();
  if (session === "" || Array.from(session).length > MAX_PROCESS_SESSION_CHARS) return null;
  return session;
}

/**
 * The client's lightweight reading of one action's intent, from its tool and
 * live arguments. The result is a bounded single line, or null when the
 * action has no deterministic description (the row then names the tool).
 */
export function liveActionSummary(
  tool: string,
  server: string | null | undefined,
  argumentsValue: unknown,
  processLabels?: ReadonlyMap<string, string>,
): string | null {
  if (!isRecord(argumentsValue)) return null;
  if (server !== null && server !== undefined) return mcpSummary(tool, argumentsValue);
  // `process_start` uses its explicit label, not a summary argument.
  if (tool === "process_start") return intentText(argumentsValue.label);
  if (BROAD_SUMMARY_TOOLS.has(tool)) {
    const intent = intentText(argumentsValue.summary);
    if (intent !== null) return intent;
  }
  switch (tool) {
    case "read_file":
    case "write_file":
    case "edit_file":
    case "list_files":
      return filePathSummary(argumentString(argumentsValue, "path"));
    case "transfer_file":
      return transferSummary(
        argumentString(argumentsValue, "from_path"),
        argumentString(argumentsValue, "to_path"),
      );
    case "run_skill_script":
      return skillScriptSummary(
        argumentString(argumentsValue, "skill"),
        argumentString(argumentsValue, "script"),
      );
    case "skill":
      return singleLineSummary(argumentString(argumentsValue, "name"));
    case "present_card":
      return singleLineSummary(argumentString(argumentsValue, "title"));
    case "shell":
      return shellSummary(argumentString(argumentsValue, "command"));
    case "screen_act":
      return screenActSummary(argumentsValue);
    case "app_windows":
      return "List app windows";
    case "app_observe":
      // A live observation names no app or window handle before the Space
      // answers: the row keeps the safe tool phrase instead.
      return "Observe app";
    case "app_act":
      return actionKindsSummary(argumentsValue, APP_ACTION_KINDS) ?? "App action";
    case "browser_act":
      return actionKindsSummary(argumentsValue, BROWSER_ACTION_KINDS) ?? "Browser action";
    // A web search row names the query; a page read row names the URL. Both
    // are the Model's own arguments, bounded to one line.
    case WEB_SEARCH_TOOL:
      return singleLineSummary(argumentString(argumentsValue, "query"));
    case WEB_FETCH_TOOL: {
      const url = argumentString(argumentsValue, "url");
      if (url === null) return null;
      const trimmed = oneLine(url.trim());
      if (trimmed === "") return null;
      return clippedText(trimmed, WEB_URL_SUMMARY_CHARS);
    }
    case "process_read":
    case "process_write":
    case "process_stop": {
      if (!processLabels) return null;
      const session = argumentString(argumentsValue, "session_id")?.trim() ?? "";
      if (session === "") return null;
      return processLabels.get(session) ?? null;
    }
    // A secret-typing tool never names its Vault entry or field, and a
    // process start without a label has no deterministic description.
    case "app_type_secret":
    case "process_start":
      return null;
    default:
      return null;
  }
}

export interface ActionResultFields {
  tool: string;
  server?: string | null;
  // The record's own status word; only a succeeded action counts a listing.
  status?: string | null;
  output?: string | null;
  truncated?: boolean;
  omittedBytes?: number | null;
  // A shell's process exit code, when the event carries one.
  exitCode?: number | null;
}

function countHint(count: number, singular: string, plural: string): string {
  return `${count} ${count === 1 ? singular : plural}`;
}

function jsonArrayCount(
  output: string,
  field: string,
  singular: string,
  plural: string,
): string | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(output);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;
  const list = parsed[field];
  if (!Array.isArray(list)) return null;
  return countHint(list.length, singular, plural);
}

/**
 * The client's short deterministic result cue for a finished action: a
 * non-zero shell exit, a complete listing's count, or nothing. Withheld Vault
 * output and truncated output never produce a cue.
 */
export function liveActionResultHint(fields: ActionResultFields): string | null {
  if (fields.server !== null && fields.server !== undefined) return null;
  if (fields.tool === "shell") {
    const code = fields.exitCode;
    if (typeof code === "number" && Number.isFinite(code) && code !== 0) return `exit ${code}`;
    return null;
  }
  if (fields.status !== "succeeded") return null;
  if (fields.truncated === true) return null;
  if ((fields.omittedBytes ?? 0) !== 0) return null;
  const output = fields.output;
  if (typeof output !== "string") return null;
  if (output === VAULT_WITHHELD_SUCCESS || output === VAULT_WITHHELD_FAILURE) return null;
  switch (fields.tool) {
    case "list_files":
      return countHint(
        output.split(/\r?\n/).filter((line) => line.trim() !== "").length,
        "entry",
        "entries",
      );
    case "list_computers":
    case "space_list_computers":
      return jsonArrayCount(output, "computers", "computer", "computers");
    case "space_list_bots":
      return jsonArrayCount(output, "bots", "bot", "bots");
    case "process_list":
      return jsonArrayCount(output, "sessions", "session", "sessions");
    case WEB_SEARCH_TOOL: {
      // A successful search names how many sources it returned, so the row
      // says what the expanded source list holds.
      const sources = webSearchSourcesFromOutput(output);
      return countHint(sources.length, "source", "sources");
    }
    default:
      return null;
  }
}
