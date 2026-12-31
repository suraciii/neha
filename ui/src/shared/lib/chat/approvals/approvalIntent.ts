// The client's one reading of a model-authored intent phrase, shared by the
// live Activity row and the Approval Card. The Space remains the authority
// for the record's summary and result cue; this lightweight copy keeps the
// same rules: a deterministic command, path, or kind chain is never shown as
// an intent, and a displayed phrase stays one bounded, control-safe line.

import { type MessageKey, t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";

// The longest broad-tool intent phrase the Space accepts.
export const MAX_INTENT_CHARS = 80;

// A `screen_act` kind in the reader's words, matching the Space's summary.
export const SCREEN_ACTION_KINDS: Record<string, string> = {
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

// The English labels of the known screen kinds: a chain built from them is
// the deterministic `screen_act` fallback, never a model intent.
const SCREEN_LABELS: ReadonlySet<string> = new Set(Object.values(SCREEN_ACTION_KINDS));

// The readable verb for each `app_act` action kind, matching the Space's
// `app_action_kind` output. The UI localizes these deterministic chains; a
// model-authored intent never matches one as a whole chain.
export const APP_ACTION_KINDS: Record<string, string> = {
  click: "click",
  double_click: "double click",
  right_click: "right click",
  type: "type",
  type_secret: "type secret",
  set_value: "set value",
  select_text: "select text",
  key: "key",
  paste: "paste",
  invoke: "invoke",
  perform_action: "perform action",
  show: "show",
  activate: "activate",
  scroll: "scroll",
  drag: "drag",
  hover: "hover",
  wait: "wait",
};

// The readable verb for each `browser_act` action kind, matching the Space's
// summary output.
export const BROWSER_ACTION_KINDS: Record<string, string> = {
  click: "click",
  fill: "fill",
  fill_secret: "fill secret",
  type: "type",
  select: "select",
  press: "press",
  scroll: "scroll",
  upload: "upload",
  switch_tab: "switch tab",
  back: "back",
};

// The catalog keys of each app and browser action label.
const APP_ACTION_KEYS: Record<string, MessageKey> = {
  click: "chat.activity.app.click",
  "double click": "chat.activity.app.doubleClick",
  "right click": "chat.activity.app.rightClick",
  type: "chat.activity.app.type",
  "type secret": "chat.activity.app.typeSecret",
  "set value": "chat.activity.app.setValue",
  "select text": "chat.activity.app.selectText",
  key: "chat.activity.app.key",
  paste: "chat.activity.app.paste",
  invoke: "chat.activity.app.invoke",
  "perform action": "chat.activity.app.performAction",
  show: "chat.activity.app.show",
  activate: "chat.activity.app.activate",
  scroll: "chat.activity.app.scroll",
  drag: "chat.activity.app.drag",
  hover: "chat.activity.app.hover",
  wait: "chat.activity.app.wait",
};

const BROWSER_ACTION_KEYS: Record<string, MessageKey> = {
  click: "chat.activity.app.click",
  fill: "chat.activity.browser.fill",
  "fill secret": "chat.activity.browser.fillSecret",
  type: "chat.activity.app.type",
  select: "chat.activity.browser.select",
  press: "chat.activity.browser.press",
  scroll: "chat.activity.app.scroll",
  upload: "chat.activity.browser.upload",
  "switch tab": "chat.activity.browser.switchTab",
  back: "chat.activity.browser.back",
};

// The safe default summaries the Space writes when no model intent exists.
const APP_DEFAULT_SUMMARIES: Record<string, string> = {
  app_windows: "List app windows",
  app_observe: "Observe app",
  app_act: "App action",
  browser_act: "Browser action",
};

const APP_DEFAULT_SUMMARY_KEYS: Record<string, MessageKey> = {
  app_windows: "tool.appWindows",
  app_observe: "tool.appObserve",
  app_act: "tool.appAct",
  browser_act: "tool.browserAct",
};

const APP_TOOL_NAMES = new Set(["app_windows", "app_observe", "app_act", "browser_act"]);

// The app tools whose summaries may name a live app/window/observation handle.
const APP_HANDLE_TOOLS = new Set([
  "app_windows",
  "app_observe",
  "app_act",
  "app_snapshot",
  "app_click",
  "app_type",
  "app_type_secret",
  "app_set_value",
  "app_scroll",
]);

// A recorded summary that is only a live handle names no readable target.
// Unambiguous machine-shaped refs are matched anywhere; a legacy named-window
// summary (`window notes`) is matched only when it is a whole ` · ` segment,
// so an ordinary sentence that mentions a window never matches.
const APP_HANDLE_TOKEN =
  /(?:^|[^A-Za-z0-9_-])(?:app-\d+|obs-\d+|@obs-\d+(?::\S*)?|@snap(?:[-:]\S*)?|snap-\d+(?::\S*)?|window-\d+|window\s+\d+|w-\d+)(?:$|[^A-Za-z0-9_-])/i;
const APP_WINDOW_HANDLE = /^window\s+\S+$/i;
// A blind-fill marker ends with its target (`... into window notes`), so a
// named window after `into` is a handle even inside that longer sentence.
const APP_WINDOW_TARGET = /\binto\s+window\s+\S+$/i;
const APP_TOOL_PREFIXES = [
  "app_windows",
  "app_observe",
  "app_act",
  "app_snapshot",
  "app_click",
  "app_type",
  "app_type_secret",
  "app_set_value",
  "app_scroll",
];

// Whether a recorded app summary would only expose a live handle to the
// reader. The Space keeps these off new records; an older record is hidden
// behind the tool's own name instead.
export function hidesInternalAppSummary(tool: string, summary: string, external = false): boolean {
  if (external || !APP_HANDLE_TOOLS.has(tool)) return false;
  const body = stripAppToolPrefix(tool, summary);
  if (APP_HANDLE_TOKEN.test(body)) return true;
  if (body.split(" · ").some((part) => APP_WINDOW_HANDLE.test(part.trim()))) return true;
  return APP_WINDOW_TARGET.test(body);
}

function stripAppToolPrefix(tool: string, summary: string): string {
  const trimmed = summary.trim();
  for (const name of [tool, ...APP_TOOL_PREFIXES]) {
    for (const colon of [":", "："]) {
      const prefix = `${name}${colon}`;
      if (trimmed.startsWith(prefix)) return trimmed.slice(prefix.length).trim();
    }
  }
  return trimmed;
}

// Whether a summary is one of the deterministic safe defaults, rather than a
// model-authored intent phrase.
export function isAppDefaultSummary(tool: string, summary: string): boolean {
  const expected = APP_DEFAULT_SUMMARIES[tool];
  if (expected === undefined) return false;
  return stripAppToolPrefix(tool, summary) === expected;
}

function appLabels(
  tool: string,
): { kinds: Record<string, string>; keys: Record<string, MessageKey> } | null {
  if (tool === "app_act") return { kinds: APP_ACTION_KINDS, keys: APP_ACTION_KEYS };
  if (tool === "browser_act") return { kinds: BROWSER_ACTION_KINDS, keys: BROWSER_ACTION_KEYS };
  return null;
}

// The known English action labels of a deterministic app or browser chain,
// with an optional trailing ellipsis; null for anything else.
function appKindChain(tool: string, summary: string): string[] | null {
  const labels = appLabels(tool);
  if (labels === null) return null;
  const allowed = new Set(Object.values(labels.kinds));
  const value = summary.trim();
  if (value === "") return null;
  const tokens = value.split(" → ");
  const hasEllipsis = tokens.at(-1) === "…";
  const kinds = hasEllipsis ? tokens.slice(0, -1) : tokens;
  if (kinds.length === 0 || kinds.some((kind) => !allowed.has(kind))) return null;
  return hasEllipsis ? [...kinds, "…"] : kinds;
}

function localizeAppChain(tool: string, summary: string): string | null {
  const labels = appLabels(tool);
  const chain = appKindChain(tool, summary);
  if (labels === null || chain === null) return null;
  return chain
    .map((token) => {
      if (token === "…") return token;
      const key = labels.keys[token];
      return key === undefined ? token : t(key);
    })
    .join(" → ");
}

// Localizes one ` · ` segment when it is a chain or a safe default phrase.
function localizeAppSegment(tool: string, segment: string): string | null {
  const defaultKey = APP_DEFAULT_SUMMARY_KEYS[tool];
  if (defaultKey !== undefined && isAppDefaultSummary(tool, segment)) return t(defaultKey);
  return localizeAppChain(tool, segment);
}

// Localizes each chain or default segment of an app summary joined by ` · `,
// keeping the app name and any blind-fill marker as they were written.
function localizeAppSegments(tool: string, summary: string): string | null {
  let changed = false;
  const parts = summary.split(" · ").map((part) => {
    const localized = localizeAppSegment(tool, part);
    if (localized === null) return part;
    changed = true;
    return localized;
  });
  return changed ? parts.join(" · ") : null;
}

/**
 * Localizes the deterministic fallback the Space writes for the app-control
 * tools: the action-kind chain (`click → type`), an app name followed by a
 * chain (`Google Chrome · click → type`), and the safe default tool phrases.
 * A model-authored phrase, an unknown token, or an external tool's summary
 * comes back untouched.
 */
export function localizeAppActionFallback(
  tool: string,
  summary: string | null | undefined,
  external = false,
): string | null {
  if (summary === null || summary === undefined) return null;
  if (external) return summary;
  const defaultKey = APP_DEFAULT_SUMMARY_KEYS[tool];
  if (defaultKey !== undefined && isAppDefaultSummary(tool, summary)) return t(defaultKey);
  if (!APP_TOOL_NAMES.has(tool)) return summary;
  const trimmed = summary.trim();
  const prefix = `${tool}:`;
  const hasPrefix = trimmed.startsWith(prefix);
  const body = hasPrefix ? trimmed.slice(prefix.length).trim() : trimmed;
  const chain = localizeAppChain(tool, body);
  if (chain !== null) return hasPrefix ? `${prefix} ${chain}` : chain;
  const segments = localizeAppSegments(tool, body);
  if (segments !== null) return hasPrefix ? `${prefix} ${segments}` : segments;
  return summary;
}

// Whether a summary is a model-authored phrase rather than a deterministic
// app chain, safe default, or live handle.
function isAppFreeIntent(tool: string, summary: string): boolean {
  if (hidesInternalAppSummary(tool, summary)) return false;
  if (isAppDefaultSummary(tool, summary)) return false;
  const body = stripAppToolPrefix(tool, summary);
  if (body === `${tool} on this Computer`) return false;
  if (tool === "app_windows" && body.startsWith("List app windows · ")) return false;
  if (tool === "app_observe" && body.includes(" · ")) return false;
  if (body.split(" · ").some((part) => appKindChain(tool, part) !== null)) return false;
  return true;
}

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
export function oneLine(text: string): string {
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
export function screenKindChain(summary: string): string[] | null {
  const value = summary.trim();
  if (value === "") return null;
  const tokens = value.split(" → ");
  const hasEllipsis = tokens.at(-1) === "…";
  const kinds = hasEllipsis ? tokens.slice(0, -1) : tokens;
  if (kinds.length === 0 || kinds.some((kind) => !SCREEN_LABELS.has(kind))) return null;
  return hasEllipsis ? [...kinds, "…"] : kinds;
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
  if (
    tool === "app_windows" ||
    tool === "app_observe" ||
    tool === "app_act" ||
    tool === "browser_act"
  ) {
    return isAppFreeIntent(tool, value);
  }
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

// Normalizes an already-scrubbed intent phrase into a bounded single line.
export function intentText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (trimmed === "") return null;
  return clippedText(oneLine(trimmed), MAX_INTENT_CHARS);
}

// The card facts the Approval intent reads.
export interface ApprovalIntentFacts {
  tool: string;
  server?: string | null;
  arguments?: Record<string, unknown> | null;
}

/**
 * The model-authored phrase for an Approval's action, read only from the
 * scrubbed `summary` (or `label` for `process_start`) the Space recorded in
 * the card's arguments. A deterministic fallback or a machine value returns
 * null, so the card never presents a raw command, path, or kind chain as the
 * Bot's words. The phrase is one bounded, control-escaped line.
 */
export function approvalIntent(approval: ApprovalIntentFacts): string | null {
  if (typeof approval.tool !== "string") return null;
  if (approval.server !== undefined && approval.server !== null) return null;
  if (!isRecord(approval.arguments)) return null;
  // A broad tool's model intent lives under `summary`; a process label lives
  // under `label`. Every other key in the arguments is machine data.
  const key = approval.tool === "process_start" ? "label" : "summary";
  const raw = approval.arguments[key];
  if (typeof raw !== "string") return null;
  const cleaned = oneLine(raw);
  if (!isFreeIntentSummary(approval.tool, approval.server, cleaned)) return null;
  const normalized = normalizeFreeIntent(cleaned);
  if (normalized === "") return null;
  return escapeControls(clippedText(normalized, MAX_INTENT_CHARS));
}
