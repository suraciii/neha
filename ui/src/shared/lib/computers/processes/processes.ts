// The background processes a reader may see on a Computer, and the one wake
// the Space sends when they change. The wire shapes stay in the generated
// command map; this module owns the list's wording and the transport fan-out,
// so the Chat header and the Activity panel cannot disagree about either.

import {
  type Accessor,
  createEffect,
  createSignal,
  createStore,
  onCleanup,
  reconcile,
  untrack,
} from "solid-js";
import type { CommandResultMap, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { ProtocolError } from "@/shared/lib/errors";
import { durationLabel } from "@/shared/lib/format";

export type BackgroundProcessItem = CommandResultMap["background_process_list"]["sessions"][number];

// The conversation shapes the inspection answer carries. The generated wire
// types stay the authority; these aliases let the client read them through
// the shared computers segment without importing the generated files directly.
export type BackgroundProcessSnapshot = CommandResultMap["background_process_inspect"];
export type BackgroundProcessConversation = NonNullable<BackgroundProcessSnapshot["conversation"]>;
export type BackgroundProcessConversationTurn = BackgroundProcessConversation["turns"][number];
export type CodingAgentKind = NonNullable<BackgroundProcessItem["agent_tool"]>;

// How many ended sessions the Activity panel keeps beside the running ones.
// The Space records every session a Computer ran; a long-lived machine would
// otherwise grow a history as long as its record. The newest few tombstones
// are enough to tell a reader what just finished.
export const ENDED_PROCESS_LIMIT = 8;

// A list answer is read defensively: an older Space answers no sessions, and a
// component must show nothing rather than fail on a shape it cannot read.
export function sessionsOf(answer: unknown): BackgroundProcessItem[] {
  if (answer === null || typeof answer !== "object") return [];
  const sessions = (answer as { sessions?: unknown }).sessions;
  return Array.isArray(sessions) ? (sessions as BackgroundProcessItem[]) : [];
}

// The sessions a header counts: a process that ended no longer occupies its
// Computer, so it neither counts in the pill nor keeps it on screen.
export function runningProcesses(items: BackgroundProcessItem[]): BackgroundProcessItem[] {
  return items.filter((item) => item.status === "running");
}

// The sessions the Activity panel lists: every running one, then the newest
// ended ones up to the limit. The Space already orders running first, newest
// first, so the order is kept as it stands.
export function listedProcesses(items: BackgroundProcessItem[]): BackgroundProcessItem[] {
  const listed: BackgroundProcessItem[] = [];
  let ended = 0;
  for (const item of items) {
    if (item.status === "running") {
      listed.push(item);
      continue;
    }
    if (ended >= ENDED_PROCESS_LIMIT) continue;
    ended += 1;
    listed.push(item);
  }
  return listed;
}

// The first line of a command is its name in every surface: a recorded command
// may carry arguments, a pipe, or a heredoc that would make a row unreadable.
export function commandHeadline(command: string): string {
  const first = command.split(/\r?\n/, 1)[0]?.trim() ?? "";
  return first === "" ? command.trim() : first;
}

// What one session is called in a row. A reader allowed to inspect it sees the
// label its starter gave or the command it ran; a Computer's owner reading
// another User's process sees neither, so the row says whose process it is.
export function processTitle(item: BackgroundProcessItem): string {
  // The redaction is decided before any field is read: a record that may not be
  // inspected must not leak its label even if an older Space left one beside
  // the cleared fields.
  if (!item.can_inspect) return t("chat.processes.other");
  const label = item.label?.trim() ?? "";
  if (label !== "") return label;
  const command = item.command?.trim() ?? "";
  if (command !== "") return commandHeadline(command);
  return shortSession(item.session_id);
}

// The Bot's current name, when the Space reported one. An older Space omits
// the field; the row then shows no guessed name.
export function processBotName(item: BackgroundProcessItem): string | null {
  const name = item.bot_name?.trim() ?? "";
  return name === "" ? null : name;
}

// The Conversation name a reader may see beside the Bot. Another User's
// process never carries one, and the privacy rule is enforced before reading
// the field even if an older Space left it populated.
export function processConversationName(item: BackgroundProcessItem): string | null {
  if (!item.can_inspect) return null;
  const name = item.conversation_name?.trim() ?? "";
  return name === "" ? null : name;
}

// Whether the signed-in owner may change one Computer's background-process
// limit in Settings. Only an online Local Computer whose limit is not pinned
// by its launch option and whose daemon reported the field qualifies.
export function canAdjustBackgroundLimit(
  computer: Pick<
    Computer,
    "kind" | "owner" | "online" | "max_background_processes" | "max_background_processes_pinned"
  >,
  accountId: string | null | undefined,
): boolean {
  return (
    computer.kind === "local" &&
    accountId !== null &&
    accountId !== undefined &&
    computer.owner === accountId &&
    computer.online === true &&
    typeof computer.max_background_processes === "number" &&
    computer.max_background_processes_pinned !== true
  );
}

// A session id is long; its first characters are enough to tell two apart.
export function shortSession(session: string): string {
  return session.length > 12 ? `${session.slice(0, 8)}…` : session;
}

// The working directory shortened to its last two segments. The Activity rail
// is 320px wide: a full path would push the state and the controls off the row,
// while the project folder and its parent are what a reader recognizes.
export function shortCwd(cwd: string): string {
  const trimmed = cwd.trim().replace(/[\\/]+$/, "");
  if (trimmed === "") return cwd.trim();
  const separator = trimmed.includes("\\") && !trimmed.includes("/") ? "\\" : "/";
  const parts = trimmed.split(separator);
  if (parts.length <= 2) return trimmed;
  return `…${separator}${parts.slice(-2).join(separator)}`;
}

// The working directory a row shows, or nothing when the Computer did not
// report one (an older record, or another User's redacted process).
export function processCwd(item: BackgroundProcessItem): string | null {
  if (!item.can_inspect) return null;
  const raw = item.cwd?.trim() ?? "";
  return raw === "" ? null : shortCwd(raw);
}

// How long one running session has been up, in the reader's units. A missing
// or unreadable start time has no duration to show.
export function processDuration(item: BackgroundProcessItem, now: number): string | null {
  if (item.started_at === undefined) return null;
  const started = Date.parse(item.started_at);
  if (Number.isNaN(started)) return null;
  return durationLabel(Math.max(0, now - started));
}

// The detail after the state word: a running process names its uptime, an
// ended one names its exit code when the Computer reported one.
export function processDetail(item: BackgroundProcessItem, now: number): string | null {
  if (item.status === "running") return processDuration(item, now);
  return item.exit_code === undefined
    ? null
    : t("chat.processes.exitCode", { code: item.exit_code });
}

// Whether a running process has no active silence watch armed and will notify
// its Conversation automatically when it exits. Older Spaces omit
// `notify_on_exit`, so this stays false unless both facts are explicitly known.
export function processNotifiesOnExitOnly(item: BackgroundProcessItem): boolean {
  return item.status === "running" && item.watch_armed === false && item.notify_on_exit === true;
}

// One coding agent recognized from an explicit CLI line. The tool label is
// display copy; the session identifier is only ever read from an explicit
// flag or resume position and must survive a strict allowlist, because the
// reader can copy the resume command straight into a shell.
export interface CodingAgentMeta {
  /** Display label rendered in `<Badge tone="subtle">`: "dsh" | "pi" | "Codex" | "Claude" | "Antigravity" | "OpenCode" */
  tool: string;
  /** Safe allowlisted session identifier extracted from explicit CLI flags, if present */
  sessionId: string | null;
  /** Copy text for the session action: dsh -> sessionId; other coding agents -> safe resume command */
  copyValue: string | null;
  /** Whether copyValue is a resume command vs bare session ID (selects aria-label) */
  copyKind: "session" | "resume" | null;
}

// The six coding agents the client can recognize. The backend's `agent_tool`
// is authoritative when present; a recognised command line fills the same
// kind for an older Space that predates the field.
const CODING_AGENT_KINDS: readonly CodingAgentKind[] = [
  "dsh",
  "pi",
  "codex",
  "claude",
  "agy",
  "opencode",
];

function isCodingAgentKind(value: unknown): value is CodingAgentKind {
  return typeof value === "string" && (CODING_AGENT_KINDS as readonly string[]).includes(value);
}

// The display name beside the conversation and in the process row's Badge.
export function codingAgentLabel(kind: CodingAgentKind): string {
  switch (kind) {
    case "dsh":
      return "dsh";
    case "pi":
      return "pi";
    case "codex":
      return "Codex";
    case "claude":
      return "Claude";
    case "agy":
      return "Antigravity";
    case "opencode":
      return "OpenCode";
  }
}

// The text one copy action writes: dsh copies its session id, every other
// agent copies the command that resumes the session locally.
function codingCopyValue(kind: CodingAgentKind, sessionId: string): string {
  switch (kind) {
    case "dsh":
      return sessionId;
    case "pi":
      return `pi --session ${sessionId}`;
    case "codex":
      return `codex resume ${sessionId}`;
    case "claude":
      return `claude --resume ${sessionId}`;
    case "agy":
      return `agy --resume ${sessionId}`;
    case "opencode":
      return `opencode -s ${sessionId}`;
  }
}

// What the reader may learn about a coding agent, with the backend's own
// recognition and session id taking precedence over the command line.
export interface ResolvedCodingAgent extends CodingAgentMeta {
  kind: CodingAgentKind;
}

// A copied identifier is a shell argument whenever the reader pastes it, so
// it starts with a letter or digit and contains no quoting or metacharacter
// that any supported shell could interpret.
const SAFE_SESSION_ID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;

interface CommandToken {
  value: string;
  quoted: boolean;
  /**
   * An unquoted word ended against a shell operator that continues straight
   * into more text (`abc;rm`, `abc&calc`). Such a boundary is not read as a
   * flag value: the command was not whitespace-delimited there.
   */
  operatorAttached: boolean;
}

const COMMAND_SEPARATORS = new Set(["&&", "||", ";", "|", "&"]);

function isCommandSeparator(token: CommandToken | undefined): boolean {
  return token !== undefined && !token.quoted && COMMAND_SEPARATORS.has(token.value);
}

function isFlagBoundary(token: CommandToken): boolean {
  return isCommandSeparator(token) || (!token.quoted && token.value === "--");
}

// The command summary keeps shell metacharacters and can end inside an open
// quote where it was truncated. Split on whitespace and unquoted operators
// while carrying quotes as literal grouping: double quotes accept `\"` and
// `\\`, single quotes stay literal, and a token left open at the end is an
// incomplete fragment and produces no match.
function tokenizeCommand(line: string): CommandToken[] {
  const tokens: CommandToken[] = [];
  let value = "";
  let quoted = false;
  let active = false;
  let quote: "'" | '"' | null = null;

  const flush = (operatorAttached = false) => {
    if (!active) return;
    tokens.push({ value, quoted, operatorAttached });
    value = "";
    quoted = false;
    active = false;
  };

  for (let index = 0; index < line.length; index += 1) {
    const character = line[index] ?? "";
    if (quote === "'") {
      if (character === "'") quote = null;
      else value += character;
      active = true;
      continue;
    }
    if (quote === '"') {
      if (character === "\\") {
        const escaped = line[index + 1];
        if (escaped === '"' || escaped === "\\") {
          value += escaped;
          index += 1;
        } else {
          value += character;
        }
      } else if (character === '"') {
        quote = null;
      } else {
        value += character;
      }
      active = true;
      continue;
    }
    if (character === "'" || character === '"') {
      quote = character;
      quoted = true;
      active = true;
      continue;
    }
    if (/\s/.test(character)) {
      flush();
      continue;
    }
    if (character === "&" || character === "|" || character === ";") {
      const doubled = character !== ";" && line[index + 1] === character;
      const operator = doubled ? `${character}${character}` : character;
      const following = line[index + operator.length];
      const attached = active && !quoted && following !== undefined && !/\s/.test(following);
      flush(attached);
      tokens.push({ value: operator, quoted: false, operatorAttached: false });
      if (doubled) index += 1;
      continue;
    }
    value += character;
    active = true;
  }
  if (quote === null) flush();
  return tokens;
}

const ENV_ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;

// The index of the program itself after the wrappers a starter commonly puts
// in front of it. A path prefix is kept intact until the caller takes its
// basename, so `/usr/local/bin/dsh` still names dsh.
function executableIndex(tokens: CommandToken[]): number {
  let index = 0;
  while (index < tokens.length) {
    const token = tokens[index];
    if (token === undefined) break;
    if (token.value === "" || ENV_ASSIGNMENT.test(token.value)) {
      index += 1;
      continue;
    }
    const name = normalizedCommandName(token);
    if (name === "env") {
      index += 1;
      while (index < tokens.length) {
        const option = tokens[index]?.value ?? "";
        if (option === "-u") {
          index += 2;
          continue;
        }
        if (option === "-i" || option === "--") {
          index += 1;
          continue;
        }
        break;
      }
      continue;
    }
    if (name === "npx") {
      index += 1;
      while (tokens[index]?.value === "-y" || tokens[index]?.value === "--yes") {
        index += 1;
      }
      continue;
    }
    if (name === "pnpm" && tokens[index + 1]?.value === "exec") {
      index += 2;
      continue;
    }
    if (name === "cd") {
      // `cd <dir> && <command>` or `cd <dir>; <command>`: the directory and
      // the separator are not part of the command that names the tool. With
      // no such separator, cd is the only command on the line, so the
      // directory is not a program.
      let separator = index + 1;
      while (separator < tokens.length) {
        const candidate = tokens[separator];
        if (
          candidate !== undefined &&
          !candidate.quoted &&
          (candidate.value === "&&" || candidate.value === ";")
        ) {
          break;
        }
        separator += 1;
      }
      if (separator >= tokens.length) return tokens.length;
      index = separator + 1;
      continue;
    }
    if (isCommandSeparator(token)) {
      index += 1;
      continue;
    }
    break;
  }
  return index;
}

function commandBasename(token: string): string {
  const separator = Math.max(token.lastIndexOf("/"), token.lastIndexOf("\\"));
  return separator >= 0 ? token.slice(separator + 1) : token;
}

// Program names match case-insensitively and ignore the Windows command shim
// suffixes, so `C:\tools\dsh.exe`, `PI.EXE`, and `claude.cmd` name their tools.
function normalizedCommandName(token: CommandToken | undefined): string {
  if (token === undefined) return "";
  return commandBasename(token.value)
    .toLowerCase()
    .replace(/\.(?:exe|cmd|bat)$/, "");
}

// The next argument after one of these is prompt text, not another option.
const PROMPT_VALUE_FLAGS = new Set(["-p", "--prompt", "--print"]);

function flagValue(args: CommandToken[], names: readonly string[]): string | null {
  for (let index = 0; index < args.length; index += 1) {
    const token = args[index];
    if (token === undefined) break;
    if (isFlagBoundary(token)) return null;
    if (token.quoted) continue;
    for (const name of names) {
      if (token.value === name) {
        const value = args[index + 1];
        if (value === undefined || isFlagBoundary(value)) return null;
        if (value.operatorAttached && !value.quoted) return null;
        return value.value;
      }
      if (token.value.startsWith(`${name}=`)) {
        if (token.operatorAttached) return null;
        return token.value.slice(name.length + 1);
      }
    }
    if (PROMPT_VALUE_FLAGS.has(token.value)) {
      const value = args[index + 1];
      if (value === undefined || isFlagBoundary(value)) return null;
      index += 1;
    }
  }
  return null;
}

// The global options `codex` accepts before its `exec`/`resume` subcommand. A
// value is consumed so a model, config pair, or directory is never mistaken
// for the subcommand; the boolean options take no value. These are the
// current CLI's options (see `codex --help`); `--full-auto` was removed but is
// kept so an older installed CLI still parses. `-i`/`--image` is variadic in
// clap, so only its first value is consumed; a second one becomes a free word,
// which stops the scan instead of guessing.
const CODEX_GLOBAL_VALUE_FLAGS = new Set([
  "-a",
  "--ask-for-approval",
  "-s",
  "--sandbox",
  "-m",
  "--model",
  "-c",
  "--config",
  "-p",
  "--profile",
  "-C",
  "--cd",
  "-i",
  "--image",
  "--add-dir",
  "--enable",
  "--disable",
  "--remote",
  "--remote-auth-token-env",
  "--local-provider",
]);
const CODEX_GLOBAL_BOOLEAN_FLAGS = new Set([
  "--full-auto",
  "--approve-for-me",
  "--dangerously-bypass-approvals-and-sandbox",
  "--dangerously-bypass-hook-trust",
  "--oss",
  "--search",
  "--strict-config",
  "--worktree",
  "--no-alt-screen",
  "--no-daemon",
]);

function codexResumeArgument(token: CommandToken | undefined): string | null {
  if (token === undefined || isFlagBoundary(token)) return null;
  // A word glued to a shell operator (`abc;rm`, `abc&&id`) is not a value the
  // shell would pass through intact.
  if (token.operatorAttached && !token.quoted) return null;
  return token.value;
}

// The thread id of `codex [global flags] (exec) resume <id>`, or null when the
// line is not that shape. Only the global options above are skipped; any other
// token, a `--` boundary, or a shell separator stops the scan instead of
// guessing which word is the id.
function codexResumeId(args: CommandToken[]): string | null {
  let index = 0;
  while (index < args.length) {
    const token = args[index];
    if (token === undefined || isFlagBoundary(token)) return null;
    // A quoted word or a word glued to an operator cannot be a subcommand or
    // a global option, and the grammar has no other place for a free word.
    if (token.quoted || token.operatorAttached) return null;
    const value = token.value;
    if (CODEX_GLOBAL_BOOLEAN_FLAGS.has(value)) {
      index += 1;
      continue;
    }
    const equals = value.indexOf("=");
    if (equals > 0 && CODEX_GLOBAL_VALUE_FLAGS.has(value.slice(0, equals))) {
      index += 1;
      continue;
    }
    if (CODEX_GLOBAL_VALUE_FLAGS.has(value)) {
      const optionValue = args[index + 1];
      if (
        optionValue === undefined ||
        isFlagBoundary(optionValue) ||
        (optionValue.operatorAttached && !optionValue.quoted)
      ) {
        return null;
      }
      index += 2;
      continue;
    }
    if (value === "resume") return codexResumeArgument(args[index + 1]);
    if (value === "exec") {
      const subcommand = args[index + 1];
      if (
        subcommand === undefined ||
        subcommand.quoted ||
        subcommand.operatorAttached ||
        subcommand.value !== "resume"
      ) {
        return null;
      }
      return codexResumeArgument(args[index + 2]);
    }
    return null;
  }
  return null;
}

// What a reader may learn about a coding agent from its recorded command line.
// Nothing is read before the privacy gate: another User's redacted process has
// no label, command, directory, or session to leak.
function detectCommandAgent(
  item: BackgroundProcessItem,
): { kind: CodingAgentKind; meta: CodingAgentMeta } | null {
  if (!item.can_inspect || !item.command) return null;
  const tokens = tokenizeCommand(commandHeadline(item.command));
  const index = executableIndex(tokens);
  const program = normalizedCommandName(tokens[index]);
  if (program === "") return null;
  const args = tokens.slice(index + 1);
  let kind: CodingAgentKind;
  let collected: string | null;
  switch (program) {
    case "dsh":
      kind = "dsh";
      collected = flagValue(args, ["--session-id"]);
      break;
    case "pi":
      kind = "pi";
      collected = flagValue(args, ["--session-id", "--session"]);
      break;
    case "codex":
      kind = "codex";
      collected = codexResumeId(args);
      break;
    case "claude":
      kind = "claude";
      collected = flagValue(args, ["--resume", "-r", "--session-id"]);
      break;
    case "agy":
      kind = "agy";
      collected = flagValue(args, ["--resume", "--conversation", "-r"]);
      break;
    case "opencode":
      kind = "opencode";
      collected = flagValue(args, ["--session", "-s"]);
      break;
    default:
      return null;
  }
  const sessionId = collected !== null && SAFE_SESSION_ID.test(collected) ? collected : null;
  return {
    kind,
    meta: {
      tool: codingAgentLabel(kind),
      sessionId,
      copyValue: sessionId === null ? null : codingCopyValue(kind, sessionId),
      copyKind:
        sessionId === null ? null : kind === "dsh" ? ("session" as const) : ("resume" as const),
    },
  };
}

// What a reader may learn about a coding agent from its recorded command line.
// Nothing is read before the privacy gate: another User's redacted process has
// no label, command, directory, or session to leak.
export function detectCodingAgent(item: BackgroundProcessItem): CodingAgentMeta | null {
  return detectCommandAgent(item)?.meta ?? null;
}

/**
 * The coding agent one row belongs to. The backend's own recognition wins
 * over the command line, so a process whose starter passed its session through
 * an opaque wrapper still names its tool.
 */
export function codingAgentKind(item: BackgroundProcessItem): CodingAgentKind | null {
  if (!item.can_inspect) return null;
  if (isCodingAgentKind(item.agent_tool)) return item.agent_tool;
  return detectCommandAgent(item)?.kind ?? null;
}

/**
 * Whether a coding process row currently has a readable conversation.
 *
 * Spaces that project `conversation_available` set it to `false` once an
 * exited row has no stored snapshot and has left the Computer's post-exit
 * retention window, preventing dead "Coding chat" buttons. Older Spaces omit
 * the field and remain openable by default.
 */
export function hasReadableConversation(item: BackgroundProcessItem): boolean {
  return (
    item.can_inspect && codingAgentKind(item) !== null && item.conversation_available !== false
  );
}

/**
 * One row's coding agent facts for its Badge, session ref, and copy action.
 * The backend's `agent_tool` and `agent_session_id` are read first; only when
 * the Space does not name a safe session does the recorded command line supply
 * one. An unsafe identifier is never copied or shown.
 */
export function resolveCodingAgent(item: BackgroundProcessItem): ResolvedCodingAgent | null {
  const kind = codingAgentKind(item);
  if (kind === null) return null;
  const backendSession = item.agent_session_id;
  let sessionId: string | null = null;
  if (backendSession !== undefined) {
    if (SAFE_SESSION_ID.test(backendSession)) sessionId = backendSession;
  } else {
    const detected = detectCommandAgent(item);
    if (detected?.kind === kind) sessionId = detected.meta.sessionId;
  }
  return {
    kind,
    tool: codingAgentLabel(kind),
    sessionId,
    copyValue: sessionId === null ? null : codingCopyValue(kind, sessionId),
    copyKind:
      sessionId === null ? null : kind === "dsh" ? ("session" as const) : ("resume" as const),
  };
}

type ProcessChangeListener = (computer: string) => void;

// The transport owns one `onBackgroundProcessesChanged` slot, so one registry
// fans that wake out to every open surface. A surface subscribes on mount and
// gives the slot back when the last one leaves, which keeps a remount (or a
// page that signs out) from leaving a handler pointing at a dead component.
const listeners = new WeakMap<Commands, Set<ProcessChangeListener>>();

export function watchProcessChanges(
  commands: Commands,
  listener: ProcessChangeListener,
): () => void {
  let known = listeners.get(commands);
  if (known === undefined) {
    known = new Set();
    listeners.set(commands, known);
    commands.onBackgroundProcessesChanged = (computer) => {
      for (const current of listeners.get(commands) ?? []) current(computer);
    };
  }
  known.add(listener);
  return () => {
    const current = listeners.get(commands);
    if (current === undefined) return;
    current.delete(listener);
    if (current.size > 0) return;
    listeners.delete(commands);
    commands.onBackgroundProcessesChanged = null;
  };
}

// What one surface asks the Space for: a Conversation's processes (optionally
// one Thread's) or one Computer's. A Board's processes belong to the Board's
// container and carry the Task Thread in their thread field, so the same Chat
// filter reads a Board Thread by naming both.
export type ProcessListFilter =
  { chat: string; thread?: string | null } | { computer: string } | { all: true };

export function runningProcessCountsByThread(
  items: readonly BackgroundProcessItem[],
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const item of items) {
    if (item.status !== "running" || !item.thread) continue;
    counts.set(item.thread, (counts.get(item.thread) ?? 0) + 1);
  }
  return counts;
}

export interface ProcessList {
  /** The sessions the Space last reported for the filter. */
  items: Accessor<BackgroundProcessItem[]>;
  /** The sessions still running, in the Space's order. */
  running: Accessor<BackgroundProcessItem[]>;
  /** The Computer's current background-process limit, when the list names one
   * Computer and its daemon reported a limit; older daemons answer null. */
  computerBackgroundLimit: Accessor<number | null>;
  /** Reads the list again, after a stop or when its popover opens. */
  refresh: () => void;
  /**
   * Whether ended processes older than the rows held exist. The Space sends
   * every running process plus only the newest few ended ones, so a history
   * surface pages the rest with this flag and `loadEarlier`.
   */
  hasEarlier: Accessor<boolean>;
  /** Whether a read for older ended processes is in flight. */
  loadingEarlier: Accessor<boolean>;
  /** Reads the next older page of ended processes, when one exists. */
  loadEarlier: () => void;
  /** Whether the current filter has had at least one successful read. */
  loaded: Accessor<boolean>;
  /**
   * Whether live process data can be trusted for the current filter: true once
   * the current filter has answered cleanly (without a subsequent denial) or
   * when the Space does not offer background processes.
   */
  ready: Accessor<boolean>;
  /** Whether a first read or re-read is in flight. */
  loading: Accessor<boolean>;
  /**
   * Why the last read could not be trusted: a transport failure keeps the
   * last list on screen, while an explicit refusal or expired record clears
   * it. An older Space without the capability reports neither.
   */
  failure: Accessor<"offline" | "denied" | null>;
}

function filterKey(filter: ProcessListFilter): string {
  if ("all" in filter) return "all";
  return "computer" in filter
    ? `computer\0${filter.computer}`
    : `chat\0${filter.chat}\0${filter.thread ?? ""}`;
}

function listArguments(filter: ProcessListFilter) {
  if ("all" in filter) return {};
  if ("computer" in filter) return { computer: filter.computer };
  return filter.thread ? { chat: filter.chat, thread: filter.thread } : { chat: filter.chat };
}

// A wake asks every surface to read again. A burst of wakes — one per process
// that starts or ends in the same batch — must cost one read, not one per
// wake, so the first wake waits out this short window and the rest join it.
const PROCESS_CHANGE_SETTLE_MS = 100;

// One process is identified by its Computer and its session id together: two
// Computers may report the same session id, and neither may overwrite the
// other in a shared list.
function processRowKey(item: BackgroundProcessItem): string {
  return `${item.computer}\0${item.session_id}`;
}

// An explicit refusal, missing record, or unavailable redaction rule means
// the rows cannot be shown; a dropped connection or an unknown failure is a
// temporary reading state that may keep the last same-scope answer.
function isDeniedFailure(error: unknown): boolean {
  return (
    error instanceof ProtocolError &&
    (error.code === "forbidden" ||
      error.code === "not_found" ||
      error.code === "redaction_unavailable")
  );
}

// Whether the Space is new enough to answer the process commands. A Space that
// predates them rejects the frame, so a surface asks before its first read. A
// transport that has not greeted yet is treated as current: the request waits
// for the hello, and a stand-in in a test names only the methods it exercises.
function offersProcesses(commands: Commands): boolean {
  const probe = commands.supportsBackgroundProcesses;
  return typeof probe !== "function" || probe.call(commands);
}

// The reactive read every process surface shares: a Chat header, a Board or
// Board Thread bar, and the Activity panel all list the same rows and all
// refresh on the one ephemeral wake. A different filter starts empty, so a
// header never shows the previous Conversation's or Computer's processes while
// the new read is in flight.
export function createProcessList(
  commands: Commands,
  filter: () => ProcessListFilter | null,
): ProcessList {
  // The store holds one reactive proxy per (Computer, session id). A refresh
  // reconciles by that pair, so a row that survives swaps its fields in place
  // instead of handing <For> a new object to unmount. Reading the store back
  // into an array is what tells the list the set changed while the proxies
  // stay put.
  const [sessions, setSessions] = createStore<BackgroundProcessItem[]>([]);
  const items = () => sessions.map((item) => item);
  const [computerBackgroundLimit, setComputerBackgroundLimit] = createSignal<number | null>(null);
  const [revision, setRevision] = createSignal(0);
  const [loaded, setLoaded] = createSignal(false);
  const [readyKey, setReadyKey] = createSignal<string | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [hasEarlier, setHasEarlier] = createSignal(false);
  const [loadingEarlier, setLoadingEarlier] = createSignal(false);
  const [failure, setFailure] = createSignal<"offline" | "denied" | null>(null);
  const ready = (): boolean => {
    const current = filter();
    if (current === null) return false;
    commands.connectionRevision?.();
    if (!offersProcesses(commands)) return true;
    return readyKey() === filterKey(current);
  };
  let generation = 0;
  let listed: string | null = null;
  let pending: number | undefined;
  // A synchronous guard so a second click cannot land before the loading
  // signal renders.
  let readingEarlier = false;
  function refresh() {
    if (pending !== undefined) {
      window.clearTimeout(pending);
      pending = undefined;
    }
    setRevision((value) => value + 1);
  }
  function scheduleRefresh() {
    if (pending !== undefined) return;
    pending = window.setTimeout(() => {
      pending = undefined;
      setRevision((value) => value + 1);
    }, PROCESS_CHANGE_SETTLE_MS);
  }
  createEffect(
    () => {
      const current = filter();
      // The hello count makes a surface that mounted before the greeting
      // read once the Space's real version is known, and only then.
      const hello = commands.connectionRevision?.() ?? 0;
      return [current === null ? null : filterKey(current), current, revision(), hello] as const;
    },
    ([key, current]) => {
      const answer = ++generation;
      // A fresh list read supersedes an older history page still in flight.
      readingEarlier = false;
      setLoadingEarlier(false);
      if (key !== listed) {
        listed = key;
        setSessions(reconcile([], processRowKey));
        setComputerBackgroundLimit(null);
        setHasEarlier(false);
        setLoadingEarlier(false);
        readingEarlier = false;
        setLoaded(false);
        setReadyKey(null);
        setFailure(null);
      }
      if (current === null) {
        setLoading(false);
        return;
      }
      if (!offersProcesses(commands)) {
        // An older Space has no process list to show; keep the surface quiet
        // rather than reporting a failure it cannot act on.
        setLoading(false);
        setSessions(reconcile([], processRowKey));
        setComputerBackgroundLimit(null);
        setHasEarlier(false);
        setLoadingEarlier(false);
        readingEarlier = false;
        setLoaded(false);
        setReadyKey(null);
        setFailure(null);
        return;
      }
      setLoading(true);
      void commands
        .command("background_process_list", listArguments(current))
        .then((snapshot) => {
          if (answer !== generation) return;
          setSessions(reconcile(sessionsOf(snapshot), processRowKey));
          const limit =
            snapshot !== null && typeof snapshot === "object"
              ? (snapshot as { computer_background_limit?: unknown }).computer_background_limit
              : undefined;
          setComputerBackgroundLimit(typeof limit === "number" ? limit : null);
          setHasEarlier((snapshot as { has_more_ended?: unknown } | null)?.has_more_ended === true);
          setLoadingEarlier(false);
          readingEarlier = false;
          setLoaded(true);
          setReadyKey(key);
          setFailure(null);
          setLoading(false);
        })
        .catch((error: unknown) => {
          if (answer !== generation) return;
          setLoading(false);
          readingEarlier = false;
          setLoadingEarlier(false);
          if (isDeniedFailure(error)) {
            // Permission or the record is gone: immediately drop every row so
            // no stale title, Stop control, or conversation stays reachable.
            // `loaded` still records that this scope once answered readably.
            setSessions(reconcile([], processRowKey));
            setComputerBackgroundLimit(null);
            setHasEarlier(false);
            setLoadingEarlier(false);
            readingEarlier = false;
            setReadyKey(null);
            setFailure("denied");
            return;
          }
          // A failed read is not an empty Space. Keep the last same-scope list
          // on screen; a first failure leaves it empty and unloaded, but a
          // transient one never erases a running process or its Stop control.
          setFailure("offline");
        });
    },
  );
  // Reads the next older page of ended rows. The Space answers the same
  // running rows plus the ended rows older than the cursor; only the new ended
  // rows join the held list, in the Space's newest-first order.
  function loadEarlier() {
    const current = filter();
    if (current === null || readingEarlier || !untrack(hasEarlier)) return;
    const oldest = untrack(items)
      .filter((item) => item.status !== "running")
      .at(-1);
    if (oldest === undefined || oldest.started_at === undefined) return;
    const answer = generation;
    readingEarlier = true;
    setLoadingEarlier(true);
    void commands
      .command("background_process_list", {
        ...listArguments(current),
        before_started_at: oldest.started_at,
        before_session: oldest.session_id,
      })
      .then((snapshot) => {
        if (answer !== generation) return;
        const older = sessionsOf(snapshot).filter((item) => item.status !== "running");
        setSessions(reconcile([...untrack(items), ...older], processRowKey));
        setHasEarlier((snapshot as { has_more_ended?: unknown } | null)?.has_more_ended === true);
        readingEarlier = false;
        setLoadingEarlier(false);
      })
      .catch(() => {
        if (answer !== generation) return;
        readingEarlier = false;
        setLoadingEarlier(false);
      });
  }
  const stop = watchProcessChanges(commands, (computer) => {
    // A wake names the Computer that changed. A surface watching one Computer
    // leaves another machine's wake alone; the empty id is the transport's
    // reconnect wake and means every surface reads again.
    const current = filter();
    if (
      current !== null &&
      "computer" in current &&
      computer !== "" &&
      computer !== current.computer
    ) {
      return;
    }
    scheduleRefresh();
  });
  onCleanup(() => {
    generation += 1;
    if (pending !== undefined) {
      window.clearTimeout(pending);
      pending = undefined;
    }
    stop();
  });
  return {
    items,
    running: () => runningProcesses(items()),
    computerBackgroundLimit,
    refresh,
    hasEarlier,
    loadingEarlier,
    loadEarlier,
    loaded,
    ready,
    loading,
    failure,
  };
}
