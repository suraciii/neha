// The client's one reading of a model-authored intent phrase, shared by the
// live Activity row and the Approval Card. The Space remains the authority
// for the record's summary and result cue; this lightweight copy keeps the
// same rules: a deterministic command, path, or kind chain is never shown as
// an intent, and a displayed phrase stays one bounded, control-safe line.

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
