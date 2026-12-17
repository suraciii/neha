// What one action is doing and how it ended, read on the client from the
// event's own arguments and output. The Space remains the authority for the
// record's summary and result cue; this lightweight copy gives the live row
// the same human reading before `run_show` answers, and follows the same
// safety rules: typed text and coordinates never enter a summary, and a
// sensitive MCP argument never feeds a fallback.

import { type MessageKey, t } from "@/shared/i18n";

// The longest broad-tool intent phrase the Space accepts.
const MAX_INTENT_CHARS = 80;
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

// The broad built-in tools whose model intent phrase is the `summary`
// argument. `process_start` reuses its own `label` field instead.
const BROAD_SUMMARY_TOOLS = new Set(["shell", "screen_act", "run_skill_script"]);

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

// A `screen_act` kind in the reader's words, matching the Space's summary.
const SCREEN_ACTION_KINDS: Record<string, string> = {
  left_click: "click",
  double_click: "double click",
  triple_click: "triple click",
  right_click: "right click",
  mouse_move: "move",
  left_click_drag: "drag",
  left_mouse_down: "press",
  left_mouse_up: "release",
  type: "type",
  type_secret: "type secret",
  key: "key",
  scroll: "scroll",
  cursor_position: "cursor position",
  wait: "wait",
};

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

// The first word of an obvious shell command line. Natural-language intent
// phrases ("Check deployment config", "检查部署配置") stay outside this list.
const SHELL_COMMANDS = new Set([
  "sh",
  "bash",
  "zsh",
  "fish",
  "ls",
  "cat",
  "cp",
  "mv",
  "rm",
  "mkdir",
  "rmdir",
  "touch",
  "chmod",
  "chown",
  "find",
  "grep",
  "egrep",
  "fgrep",
  "rg",
  "sed",
  "awk",
  "cut",
  "sort",
  "uniq",
  "head",
  "tail",
  "less",
  "more",
  "wc",
  "tee",
  "xargs",
  "diff",
  "patch",
  "curl",
  "wget",
  "ssh",
  "scp",
  "rsync",
  "tar",
  "zip",
  "unzip",
  "gzip",
  "git",
  "pytest",
  "py.test",
  "python",
  "python3",
  "pip",
  "pip3",
  "node",
  "npm",
  "npx",
  "pnpm",
  "yarn",
  "bun",
  "deno",
  "cargo",
  "rustc",
  "go",
  "make",
  "cmake",
  "ninja",
  "just",
  "docker",
  "podman",
  "kubectl",
  "helm",
  "sudo",
  "env",
  "export",
  "source",
  "cd",
  "pwd",
  "echo",
  "printf",
  "sleep",
  "date",
  "true",
  "false",
  "which",
  "whereis",
  "ln",
  "stat",
  "jq",
  "yq",
  "tmux",
  "systemctl",
  "service",
  "journalctl",
  "apt",
  "apt-get",
  "yum",
  "dnf",
  "brew",
  "nix",
  "uv",
  "ruff",
  "black",
  "mypy",
  "tsc",
  "eslint",
  "vitest",
  "jest",
  "playwright",
  "cypress",
]);

// Shell syntax, a path, or a flag names a command line rather than a phrase.
const SHELL_SYNTAX = /[|&;<>$`(){}[\]*?~\\'"=\n]/;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// Replaces control characters with spaces so a summary stays one line.
function oneLine(text: string): string {
  let result = "";
  for (const character of text) {
    const code = character.codePointAt(0) ?? 0;
    result += code <= 0x1f || (code >= 0x7f && code <= 0x9f) ? " " : character;
  }
  return result;
}

// Clips text to at most `maximum` characters, marking a cut with an ellipsis.
export function clippedText(text: string, maximum: number): string {
  if (maximum <= 0) return "";
  const characters = Array.from(text);
  if (characters.length <= maximum) return text;
  return `${characters.slice(0, Math.max(0, maximum - 1)).join("")}…`;
}

// The known English screen-kind labels of a deterministic `screen_act`
// fallback chain, with an optional trailing ellipsis; null for anything else.
function screenKindChain(summary: string): string[] | null {
  const value = summary.trim();
  if (value === "") return null;
  const tokens = value.split(" → ");
  const hasEllipsis = tokens.at(-1) === "…";
  const kinds = hasEllipsis ? tokens.slice(0, -1) : tokens;
  if (kinds.length === 0 || kinds.some((kind) => !SCREEN_LABEL_KEYS.has(kind))) return null;
  return hasEllipsis ? [...kinds, "…"] : kinds;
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

// A shell summary that is really the command's first line, not a model intent.
function isShellCommandFallback(summary: string): boolean {
  const value = summary.trim();
  if (value === "") return true;
  if (SHELL_SYNTAX.test(value)) return true;
  if (
    value.startsWith("./") ||
    value.startsWith("../") ||
    value.startsWith("/") ||
    value.startsWith("~")
  ) {
    return true;
  }
  const tokens = value.split(/\s+/).filter((token) => token !== "");
  // A bare non-ASCII word or phrase is a model intent; a bare ASCII word is a
  // command name ("pytest", "ls", "make").
  if (tokens.length <= 1) return !/[\u0080-\uFFFF]/.test(value);
  if (tokens.slice(1).some((token) => token.startsWith("-"))) return true;
  return SHELL_COMMANDS.has((tokens[0] ?? "").toLowerCase());
}

/**
 * Whether one action's summary is a model-authored intent phrase on a broad
 * tool, rather than a deterministic path, command, kind chain, or object. The
 * L0 phrase picks its grammar by this answer; the merge key never does.
 */
export function isFreeIntentSummary(
  tool: string,
  server: string | null | undefined,
  summary: string | null | undefined,
): boolean {
  if (typeof summary !== "string") return false;
  const value = summary.trim();
  if (value === "" || value === tool) return false;
  if (server !== null && server !== undefined) return false;
  if (tool === "process_start") return true;
  if (tool === "shell") return !isShellCommandFallback(value);
  if (tool === "screen_act") return screenKindChain(value) === null;
  if (tool === "run_skill_script") return !value.includes(" / ");
  return false;
}

// Drops a leading 正在 from a free intent so the "正在{intent}…" template never
// reads "正在正在…".
export function normalizeFreeIntent(summary: string): string {
  return summary
    .trim()
    .replace(/^正在\s*/, "")
    .trim();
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
  return value;
}

// Normalizes an already-scrubbed intent phrase into a bounded single line.
function intentText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (trimmed === "") return null;
  return clippedText(oneLine(trimmed), MAX_INTENT_CHARS);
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
 * The client's lightweight reading of one action's intent, from its tool and
 * live arguments. The result is a bounded single line, or null when the
 * action has no deterministic description (the row then names the tool).
 */
export function liveActionSummary(
  tool: string,
  server: string | null | undefined,
  argumentsValue: unknown,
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
    case "shell":
      return shellSummary(argumentString(argumentsValue, "command"));
    case "screen_act":
      return screenActSummary(argumentsValue);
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
    default:
      return null;
  }
}
