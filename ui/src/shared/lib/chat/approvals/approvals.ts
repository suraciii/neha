// A Chat's approval cards: their order, the ones a read keeps, the offer
// the page gives each one time to answer, and the event that asks.

import type {
  Approval,
  ApprovalApp,
  ApprovalAudienceView,
  ApprovalReason,
  ApprovalScope,
  AudienceApproval,
  Caution,
  GroupApproval,
  RecordEvent,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";
import { compareSeq } from "@/shared/lib/primitives";
import {
  approvalIntent,
  hidesInternalAppSummary,
  localizeAppActionFallback,
} from "./approvalIntent";
import { readOutgoingDraft, readOutgoingDraftValues } from "./outgoingDraft";

// Approvals arrive in order of their identifiers, which carry the time.
export function byApproval(left: Approval, right: Approval): number {
  return left.approval.localeCompare(right.approval);
}

// The Group audience projection has a Conversation where a complete Approval
// has a Chat. The shape itself is the authority for which one the Space sent.
export function isAudienceApproval(card: GroupApproval): card is AudienceApproval {
  return "conversation" in card;
}

export function approvalConversation(card: GroupApproval): string {
  return isAudienceApproval(card) ? card.conversation : card.chat;
}

// How a waiting Group Approval card addresses its reader: L1 has no state
// line, L2 names the member it waits for and keeps the controls, and L3
// explains who can answer or why this viewer cannot.
export type ApprovalNoticeKind = "cover" | "waiting" | "owner" | "manager";

export function approvalNoticeKind(
  card: AudienceApproval,
  viewerId?: string,
): ApprovalNoticeKind | null {
  if (card.decided != null || card.expired === true) return null;
  const direct =
    typeof card.direct === "boolean"
      ? card.direct
      : viewerId !== undefined && card.waiting_on === viewerId && card.can_answer === true;
  if (direct) return null;
  if (card.can_answer === true) return "cover";
  if (
    card.owner_only === true ||
    (card.owner_only === undefined &&
      (card.reason === "first_use_local" ||
        card.reason === "computer_permission" ||
        card.reason === "app_access" ||
        card.reason === "app_foreground"))
  )
    return "owner";
  if (card.reason === "space_management") return "manager";
  return "waiting";
}

export function byGroupApproval(left: GroupApproval, right: GroupApproval): number {
  return left.approval.localeCompare(right.approval);
}

// A Group keeps answered projections as well as waiting ones, so a member sees
// the outcome without receiving the Acting User's private action details.
export function mergeGroupApprovals(
  listed: GroupApproval[],
  shown: GroupApproval[],
): GroupApproval[] {
  const merged = new Map<string, GroupApproval>();
  for (const card of shown) {
    if (card.decided === true || card.decided === false || card.expired === true)
      merged.set(card.approval, card);
  }
  for (const card of listed) {
    const known = merged.get(card.approval);
    if (!known) {
      merged.set(card.approval, card);
      continue;
    }
    if (
      isWaitingApproval(known) &&
      known.expired !== true &&
      (card.expired === true || !isWaitingApproval(card))
    ) {
      merged.set(card.approval, card);
      continue;
    }
    // The Space's read may be the first word to carry the Subagent's title or
    // the Thread that holds its Run, so the Card the record sent before it
    // keeps the source and the placement the answer names.
    const title = known.subagent_title ?? card.subagent_title;
    const thread = known.thread ?? card.thread;
    if (title !== known.subagent_title || thread !== known.thread) {
      merged.set(card.approval, {
        ...known,
        ...(title ? { subagent_title: title } : {}),
        ...(thread ? { thread } : {}),
      });
    }
  }
  return [...merged.values()].sort(byGroupApproval);
}

// The cards a refresh keeps: what the Space still lists, and the ones this
// page answered, which the Space no longer lists.
export function mergeApprovals(listed: Approval[], shown: Approval[]): Approval[] {
  const merged = new Map<string, Approval>();
  for (const approval of shown) {
    if (!isWaitingApproval(approval) || approval.expired === true)
      merged.set(approval.approval, approval);
  }
  for (const approval of listed) {
    let known = merged.get(approval.approval);
    if (known && !known.subagent_title && approval.subagent_title) {
      known = { ...known, subagent_title: approval.subagent_title };
      merged.set(approval.approval, known);
    }
    if (!known) merged.set(approval.approval, approval);
    else if (isWaitingApproval(known) && known.expired !== true && !isWaitingApproval(approval))
      merged.set(approval.approval, approval);
    else if (
      isWaitingApproval(known) &&
      known.expired !== true &&
      approval.expired === true &&
      (!known.seq || !approval.seq || compareSeq(approval.seq, known.seq) > 0)
    )
      merged.set(approval.approval, approval);
  }
  return [...merged.values()].sort(byApproval);
}

// The approval a `neha.approval.requested` event carries, when it is whole.
// The event's optional fields keep their three states: a string, null, or absent.
/// Every Approval reason the Space sends to the Acting User.
///
/// A transfer and an SSH action each carry their own reason, and both arrive
/// through this parser, so the list must name them or the Card disappears.
const APPROVAL_REASONS = new Set<ApprovalReason>([
  "first_use_local",
  "first_screen_use",
  "first_app_control",
  "first_script_run",
  "first_mcp_call",
  "rule",
  "grant",
  "read_grant",
  "space_management",
  "review",
  "cross_computer_pivot",
  "ssh_action",
  "computer_permission",
  "app_access",
  "app_foreground",
]);

const REVIEW_CONTEXTS = new Set<string>([
  "process_wake",
  "process_wake_external",
  "automation",
  "automation_external",
  "subagent",
  "external_content",
]);

function readReviewContext(value: unknown): Approval["review_context"] {
  return typeof value === "string" && REVIEW_CONTEXTS.has(value)
    ? (value as Approval["review_context"])
    : undefined;
}

function readApprovalApp(value: unknown): ApprovalApp | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const app = value as Record<string, unknown>;
  if (
    typeof app.app_id !== "string" ||
    app.app_id === "" ||
    typeof app.app_name !== "string" ||
    app.app_name === "" ||
    typeof app.also_allow_local !== "boolean"
  ) {
    return null;
  }
  return {
    app_id: app.app_id,
    app_name: app.app_name,
    ...(typeof app.window_title === "string" ? { window_title: app.window_title } : {}),
    also_allow_local: app.also_allow_local,
  };
}

export function approvalRequested(event: RecordEvent): Approval | null {
  if (event.kind !== "neha.approval.requested") return null;
  const data = event.data;
  // A Group member reads the audience projection instead of the full ask.
  if (!("run" in data)) return null;
  const text = (key: keyof typeof data): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const approval = text("approval");
  const run = text("run");
  const bot = text("bot");
  const chat = text("chat");
  const action = text("action");
  const tool = text("tool");
  const summary = text("summary");
  const reason = data.reason;
  if (!approval || !run || !bot || !chat || !action || !tool || !summary) return null;
  // Every reason the Space can send needs a Card: a reason left out here is an
  // Approval the browser never shows and the User can never answer.
  if (!APPROVAL_REASONS.has(reason as ApprovalReason)) return null;
  const card: Approval = {
    approval,
    run,
    bot,
    chat,
    action,
    step: typeof data.step === "number" ? data.step : 0,
    tool,
    summary,
    reason,
    ambiguous: data.ambiguous === true,
    rule: text("rule"),
  };
  const app = readApprovalApp(data.app);
  if (app !== null) card.app = app;
  const arguments_ = data.arguments;
  if (arguments_ !== null && typeof arguments_ === "object" && !Array.isArray(arguments_)) {
    card.arguments = arguments_ as Record<string, unknown>;
  }
  // The cautions the Space named. A record written before the cautions list
  // has no list; a caution this client does not know is dropped.
  card.cautions = knownCautions(data.cautions);
  card.cwd = text("cwd");
  if (data.path_style === "posix" || data.path_style === "windows") {
    card.path_style = data.path_style;
  }
  // The Space names the server by identifier; a card treats a tool as the
  // server's when the record says so, whatever the tool is called.
  card.server = text("server");
  card.script = text("script");
  // A null here is the Space saying that no lasting rule can come from the
  // action. It must not read as silence, or the page would offer what the
  // Space refuses. The named range is data, so the card words it.
  if (data.lasting_scope === null) card.lasting_scope = null;
  else if (typeof data.lasting_scope === "string") card.lasting_scope = data.lasting_scope;
  else if (typeof data.lasting_scope === "object")
    card.lasting_scope = data.lasting_scope as ApprovalScope;
  if (data.lasting_scope_display === null) card.lasting_scope_display = null;
  else if (typeof data.lasting_scope_display === "string")
    card.lasting_scope_display = data.lasting_scope_display;
  else if (typeof data.lasting_scope_display === "object")
    card.lasting_scope_display = data.lasting_scope_display as ApprovalScope;
  card.computer = text("computer");
  card.acting = text("acting");
  card.call = text("call");
  card.index = typeof data.index === "number" ? data.index : null;
  if ("expires_at" in data) card.expires_at = text("expires_at");
  card.expired = false;
  // The request cursor. A later decision overwrites the card's own seq for
  // stale-event arbitration; approvalSeqs keeps this first value for placement.
  card.seq = event.seq;
  // The sentence Auto review gave for asking; a card it did not judge has none.
  card.review_reason = text("review_reason") ?? undefined;
  const reviewContext = readReviewContext((data as { review_context?: unknown }).review_context);
  if (reviewContext) card.review_context = reviewContext;
  // Auto review was chosen but no review Model was usable, so the card asks
  // the User directly. Older Spaces omit the field.
  if ((data as { review_unavailable?: unknown }).review_unavailable === true) {
    card.review_unavailable = true;
  }
  // Auto review was chosen but the reviewer did not finish. Older Spaces omit
  // the field.
  if ((data as { review_failed?: unknown }).review_failed === true) {
    card.review_failed = true;
  }
  // The exact unencrypted page origin pinned by a one-time Vault fill
  // approval. Older Spaces omit the field.
  const httpFillOrigin = (data as { http_fill_origin?: unknown }).http_fill_origin;
  if (typeof httpFillOrigin === "string" && httpFillOrigin !== "") {
    card.http_fill_origin = httpFillOrigin;
  }
  // The editable outgoing draft, when this card asks to send externally. An
  // older Space strips the field and the card keeps the ordinary shape.
  const outgoingDraft = readOutgoingDraft((data as { outgoing_draft?: unknown }).outgoing_draft);
  if (outgoingDraft !== undefined) card.outgoing_draft = outgoingDraft;
  const decidedOutgoingDraft = readOutgoingDraftValues(
    (data as { decided_outgoing_draft?: unknown }).decided_outgoing_draft,
  );
  if (decidedOutgoingDraft !== undefined) card.decided_outgoing_draft = decidedOutgoingDraft;

  return card;
}

// The bounded Approval ask a Group member other than the Acting User reads. A
// decision or an expiry projects a smaller subset of its own, which the runtime
// reads directly rather than through this card.
export function approvalAudience(event: RecordEvent): ApprovalAudienceView | null {
  if (event.kind !== "neha.approval.requested") return null;
  const data = event.data;
  // Only the projection names the Conversation; the full payload has none.
  if (!("conversation" in data)) return null;
  const text = (key: keyof typeof data): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const approval = text("approval");
  const conversation = text("conversation");
  const bot = text("bot");
  const tool = text("tool");
  const waitingOn = text("waiting_on");
  if (!approval || !conversation || !bot || !tool || !waitingOn) return null;
  const view: AudienceApproval = {
    approval,
    conversation,
    bot,
    tool,
    cautions: knownCautions(data.cautions),
    waiting_on: waitingOn,
    decided: data.decided === true ? true : data.decided === false ? false : null,
    can_answer: data.can_answer === true,
  };
  if (data.direct === true) view.direct = true;
  if (data.owner_only === true) view.owner_only = true;
  if (data.can_last === true) view.can_last = true;
  const app = readApprovalApp(data.app);
  if (app !== null) view.app = app;
  // The server's bounded projection names the same machine, action, and
  // scrubbed arguments the full ask carries. Passing them through keeps a
  // live Group Card identical to the history a refresh reads.
  const computer = text("computer");
  if (computer) view.computer = computer;
  const action = text("action");
  if (action) view.action = action;
  const arguments_ = data.arguments;
  if (arguments_ !== null && typeof arguments_ === "object" && !Array.isArray(arguments_)) {
    view.arguments = arguments_ as Record<string, unknown>;
  }
  const summary = text("summary");
  if (summary) view.summary = summary;
  // The Space names the Subagent whose Run asks, and the Thread it waits in,
  // when it knows them: a Group member reads the source instead of a bare tool.
  const server = text("server");
  if (server) view.server = server;
  const subagentTitle = text("subagent_title");
  if (subagentTitle) view.subagent_title = subagentTitle;
  const reviewReason = text("review_reason");
  if (reviewReason) view.review_reason = reviewReason;
  const reviewContext = readReviewContext((data as { review_context?: unknown }).review_context);
  if (reviewContext) view.review_context = reviewContext;
  if ((data as { review_unavailable?: unknown }).review_unavailable === true) {
    (view as unknown as { review_unavailable?: boolean }).review_unavailable = true;
  }
  if ((data as { review_failed?: unknown }).review_failed === true) {
    (view as unknown as { review_failed?: boolean }).review_failed = true;
  }
  const httpFillOrigin = (data as { http_fill_origin?: unknown }).http_fill_origin;
  if (typeof httpFillOrigin === "string" && httpFillOrigin !== "") {
    view.http_fill_origin = httpFillOrigin;
  }
  const reason = data.reason;
  if (typeof reason === "string" && APPROVAL_REASONS.has(reason as ApprovalReason)) {
    view.reason = reason as ApprovalReason;
  }
  // An ambiguous command forced the ask without a rule matching, so the Group
  // card keeps its real command open as the Acting User's card does. Only a
  // stated `true` counts: an older Space sends no flag, which is not ambiguous.
  if (data.ambiguous === true) view.ambiguous = true;
  const thread = text("thread");
  if (thread) view.thread = thread;
  const cwd = text("cwd");
  if (cwd) view.cwd = cwd;
  const lastingScope = data.lasting_scope;
  if (lastingScope !== null && typeof lastingScope === "object" && !Array.isArray(lastingScope)) {
    view.lasting_scope = lastingScope as ApprovalScope;
  }
  const expiresAt = text("expires_at");
  if (expiresAt) view.expires_at = expiresAt;
  if (data.expired === true) view.expired = true;
  const outgoingDraft = readOutgoingDraft((data as { outgoing_draft?: unknown }).outgoing_draft);
  if (outgoingDraft !== undefined) view.outgoing_draft = outgoingDraft;
  const decidedOutgoingDraft = readOutgoingDraftValues(
    (data as { decided_outgoing_draft?: unknown }).decided_outgoing_draft,
  );
  if (decidedOutgoingDraft !== undefined) view.decided_outgoing_draft = decidedOutgoingDraft;
  return view;
}

// The tools whose Always allow covers a directory.
const FILE_TOOLS = new Set(["read_file", "write_file", "edit_file", "list_files"]);

// The first words that run arbitrary code, wrap another command, change shell
// state, or destroy data never become a lasting local scope. The Space uses
// the same list when it derives a rule, so the local fallback stays aligned.
const HIGH_RISK_FIRST_WORDS = new Set([
  "sh",
  "bash",
  "zsh",
  "fish",
  "cmd",
  "powershell",
  "pwsh",
  "node",
  "ruby",
  "perl",
  "rm",
  "mv",
  "dd",
  "curl",
  "wget",
  "sudo",
  "env",
  "xargs",
  "nohup",
  "timeout",
  "exec",
  "eval",
  "open",
  "start",
  "command",
  "cd",
  "export",
  "unset",
  "set",
  "source",
  "alias",
  "unalias",
  "trap",
  "builtin",
  "kill",
  "time",
  "watch",
  "nice",
  "stdbuf",
  "setsid",
  "npx",
  "pnpx",
  "parallel",
  "ssh",
]);

// Subcommand-style CLIs whose lasting prefix names the subcommand too.
const SUBCOMMAND_CLIS = new Set(["git", "cargo", "npm", "pnpm", "yarn", "kubectl", "gh"]);

// One subcommand word: letters, digits, `_`, or `-` (never a leading flag).
const SUBCOMMAND_WORD = /^[A-Za-z0-9_-]+$/;

// A leading environment assignment changes what the command runs under.
const ENV_ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;

// A summary longer than this, or with more lines, starts folded.

type Scope = { key: MessageKey; params: Record<string, string> };

// Whether the User has not answered this approval. The record spells an
// unanswered card two ways — an absent answer and an empty one — so both count
// as waiting, and the Chat, its cards, and the page's expiry all read this one
// predicate.
export function isWaitingApproval(approval: Pick<Approval, "decided">): boolean {
  return approval.decided !== true && approval.decided !== false;
}

// The cautions this client knows, in the order the record lists them. A record
// written by a later build may name one this client does not know; it is
// dropped rather than shown as an identifier.
const CAUTIONS = new Set<Caution>(["not_undoable", "changes_security", "shares_data"]);

// The cautions a record value names, keeping the ones this client knows.
//
// A record written by a later build may name one this client does not know; it
// is dropped rather than shown as an identifier. A record written before the
// cautions list has no list at all.
export function knownCautions(value: unknown): Caution[] {
  if (!Array.isArray(value)) return [];
  return value.filter((caution): caution is Caution => CAUTIONS.has(caution as Caution));
}

// The cautions the Space named for the action.
//
// A record written before the cautions list carries none, and the client
// shows no caution for it. The page never derives a caution from the tool,
// because a tool alone cannot say what an action changes or shares.
export function cautionsOf(approval: Approval): Caution[] {
  return knownCautions(approval.cautions);
}

// The card facts shared by ApprovalCard and GroupApprovalCard presentation helpers.
export interface ApprovalPresentationFacts {
  tool: string;
  server?: string | null;
  summary?: string | null;
  arguments?: Record<string, unknown> | null;
  reason?: string | null;
  app?: ApprovalApp | null;
  ambiguous?: boolean | null;
  cautions?: Caution[] | null;
  cwd?: string | null;
  path_style?: Approval["path_style"] | null;
  lasting_scope?: ApprovalScope | string | null;
  outgoing_draft?: unknown;
  http_fill_origin?: string | null;
}

export type ApprovalRiskFacts = ApprovalPresentationFacts;

export type DestructiveApprovalKind = "deletes_files" | "not_undoable";

export type VisibleApprovalCaution =
  "deletes_files" | "not_undoable" | "changes_security" | "shares_data";

// Built-in tools whose action permanently deletes an object or credential.
function isDestructiveBuiltinTool(tool: string): boolean {
  return (
    tool.startsWith("space_delete_") || tool === "automation_delete" || tool === "delete_credential"
  );
}

const DELETE_FILE_CLIS = new Set(["rm", "rmdir", "shred", "remove-item", "del", "erase"]);
const IRREVERSIBLE_CLIS = new Set([
  "dd",
  "mkfs",
  "format",
  "truncate",
  "chmod",
  "chown",
  "kill",
  "killall",
  "pkill",
  "stop-process",
  "taskkill",
]);
const INLINE_SHELL_CLIS = new Set(["sh", "bash", "zsh", "dash", "fish", "ash"]);
const POWERSHELL_CLIS = new Set(["pwsh", "powershell"]);
const GIT_GLOBAL_VALUE_FLAGS = new Set([
  "-C",
  "-c",
  "--git-dir",
  "--work-tree",
  "--namespace",
  "--super-prefix",
  "--config-env",
]);
const SUDO_VALUE_FLAGS = new Set([
  "-u",
  "-g",
  "-h",
  "-p",
  "-C",
  "-D",
  "-R",
  "-T",
  "-U",
  "--user",
  "--group",
  "--host",
  "--prompt",
  "--chroot",
  "--chdir",
]);
const ENV_VALUE_FLAGS = new Set(["-u", "-C", "-S", "--unset", "--chdir", "--split-string"]);
const NICE_VALUE_FLAGS = new Set(["-n", "--adjustment"]);
const TIMEOUT_VALUE_FLAGS = new Set(["-k", "-s", "--kill-after", "--signal"]);
const STDBUF_VALUE_FLAGS = new Set(["-i", "-o", "-e"]);
const XARGS_VALUE_FLAGS = new Set([
  "-I",
  "-J",
  "-L",
  "-n",
  "-P",
  "-s",
  "-d",
  "-E",
  "-a",
  "-R",
  "--replace",
  "--max-lines",
  "--max-args",
  "--max-procs",
  "--max-chars",
  "--delimiter",
  "--eof",
  "--arg-file",
]);
const SIMPLE_WRAPPERS = new Set(["command", "nohup", "time", "exec", "setsid"]);
const FACT_ONLY_WRAPPERS = new Set(["npx", "pnpx", "bunx"]);

// Strips a matching ` (in <cwd>)` or truncated ` (in <prefix>…)` suffix when
// `cwd` is known, keeping literal command parentheticals untouched.
function stripRecordedCwdSuffix(
  text: string,
  cwd: string | null | undefined,
  escapeCwd = true,
): string {
  const cleanCwd = cwd ? (escapeCwd ? escapeControls(cwd) : cwd) : null;
  if (!cleanCwd) return text;
  const exactSuffix = ` (in ${cleanCwd})`;
  if (text.endsWith(exactSuffix)) return text.slice(0, -exactSuffix.length);
  if (text.endsWith(")")) {
    const marker = text.lastIndexOf(" (in ");
    if (marker >= 0) {
      const inner = text.slice(marker + 5, -1);
      if (inner.endsWith("…")) {
        const prefix = inner.slice(0, -1);
        if (prefix.length > 0 && cleanCwd.startsWith(prefix)) {
          return text.slice(0, marker);
        }
      }
    }
  }
  return text;
}

function unescapedRawDetail(
  approval: Pick<ApprovalPresentationFacts, "tool" | "summary" | "cwd">,
): string {
  const summary = (approval.summary ?? "").trim();
  if (summary === "") return "";
  const withoutCwd = stripRecordedCwdSuffix(summary, approval.cwd, false);
  const prefix = `${approval.tool}:`;
  if (withoutCwd.startsWith(prefix)) return withoutCwd.slice(prefix.length).trim();
  return withoutCwd;
}

function commandTextOf(approval: ApprovalPresentationFacts): string {
  if (typeof approval.arguments?.command === "string" && approval.arguments.command.trim() !== "") {
    return approval.arguments.command.trim();
  }
  return unescapedRawDetail(approval);
}

function findSubshellEnd(command: string, start: number, windows: boolean): number {
  let depth = 1;
  let single = false;
  let double = false;
  for (let index = start; index < command.length; index++) {
    const ch = command.charAt(index);
    if (single) {
      if (ch === "'") single = false;
      continue;
    }
    if (double) {
      if (!windows && ch === "\\" && index + 1 < command.length) {
        index++;
        continue;
      }
      if (ch === '"') double = false;
      continue;
    }
    if (ch === "'") {
      single = true;
      continue;
    }
    if (ch === '"') {
      double = true;
      continue;
    }
    if (!windows && ch === "\\" && index + 1 < command.length) {
      index++;
      continue;
    }
    if (ch === "(") depth += 1;
    else if (ch === ")") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return command.length - 1;
}

function findBacktickEnd(command: string, start: number, windows: boolean): number {
  for (let index = start; index < command.length; index++) {
    const ch = command.charAt(index);
    if (!windows && ch === "\\" && index + 1 < command.length) {
      index++;
      continue;
    }
    if (ch === "`") return index;
  }
  return command.length - 1;
}

// Splits a shell command into unquoted stages on `;`, `&&`, `||`, `|`, `&`
// (outside redirections), `\n`, `\r`, `(`, `)`, while respecting single/double
// quotes and POSIX backslashes. Also extracts `$(...)` and backtick bodies.
function splitShellStages(command: string, windows: boolean): string[] {
  const stages: string[] = [];
  let current = "";
  let single = false;
  let double = false;

  const flush = () => {
    const trimmed = current.trim();
    if (trimmed !== "") stages.push(trimmed);
    current = "";
  };

  for (let index = 0; index < command.length; index++) {
    const ch = command.charAt(index);
    if (single) {
      current += ch;
      if (ch === "'") single = false;
      continue;
    }
    if (double) {
      if (!windows && ch === "\\" && index + 1 < command.length) {
        current += ch + command.charAt(index + 1);
        index++;
        continue;
      }
      if (ch === '"') {
        current += ch;
        double = false;
        continue;
      }
      if (ch === "$" && command.charAt(index + 1) === "(") {
        const end = findSubshellEnd(command, index + 2, windows);
        if (end > index + 2) {
          stages.push(...splitShellStages(command.slice(index + 2, end), windows));
        }
        current += command.slice(index, end + 1);
        index = end;
        continue;
      }
      if (ch === "`") {
        const end = findBacktickEnd(command, index + 1, windows);
        if (end > index + 1) {
          stages.push(...splitShellStages(command.slice(index + 1, end), windows));
        }
        current += command.slice(index, end + 1);
        index = end;
        continue;
      }
      current += ch;
      continue;
    }

    if (ch === "'") {
      single = true;
      current += ch;
      continue;
    }
    if (ch === '"') {
      double = true;
      current += ch;
      continue;
    }
    if (!windows && ch === "\\" && index + 1 < command.length) {
      current += ch + command.charAt(index + 1);
      index++;
      continue;
    }
    if (ch === "$" && command.charAt(index + 1) === "(") {
      const end = findSubshellEnd(command, index + 2, windows);
      if (end > index + 2) {
        stages.push(...splitShellStages(command.slice(index + 2, end), windows));
      }
      current += command.slice(index, end + 1);
      index = end;
      continue;
    }
    if (ch === "`") {
      const end = findBacktickEnd(command, index + 1, windows);
      if (end > index + 1) {
        stages.push(...splitShellStages(command.slice(index + 1, end), windows));
      }
      current += command.slice(index, end + 1);
      index = end;
      continue;
    }
    if (ch === ";" || ch === "\n" || ch === "\r" || ch === "(" || ch === ")") {
      flush();
      continue;
    }
    if (ch === "|") {
      flush();
      if (command.charAt(index + 1) === "|") index++;
      continue;
    }
    if (ch === "&") {
      const prev = index > 0 ? command.charAt(index - 1) : "";
      const next = command.charAt(index + 1);
      if (next === "&") {
        flush();
        index++;
        continue;
      }
      if (prev === ">" || prev === "<" || next === ">") {
        current += ch;
        continue;
      }
      flush();
      continue;
    }
    current += ch;
  }
  flush();
  return stages;
}

/**
 * Splits one shell command into display-only steps at reliable top-level
 * `&&`, `;`, and newline boundaries, keeping the separator on the step it
 * ends. Pipes and redirections stay inside their step. Quotes are respected;
 * an unterminated quote, heredoc, subshell, command substitution, comment,
 * background operator, or any backslash falls back to the complete original
 * command. It never rewrites the command's tokens: the original string stays
 * the one copied and executed.
 */
export function splitShellCommandSteps(command: string): string[] {
  const original = command;
  const source = command.trim();
  if (source === "") return [original];
  // A Space-bounded summary appends an ellipsis note; its newline is not a
  // shell step boundary.
  if (source.split(/\r?\n/).some((line) => line.trimStart().startsWith("…"))) {
    return [original];
  }
  const steps: string[] = [];
  let start = 0;
  let single = false;
  let double = false;

  const flush = (end: number, operator: "&&" | ";" | "\n" | null): boolean => {
    if (single || double) return false;
    const part = source.slice(start, end).trim();
    if (part === "") return false;
    if (operator === "&&") steps.push(`${part} &&`);
    else if (operator === ";") steps.push(`${part};`);
    else steps.push(part);
    return true;
  };

  for (let index = 0; index < source.length; index++) {
    const ch = source.charAt(index);
    if (single) {
      if (ch === "'") single = false;
      continue;
    }
    if (double) {
      if (ch === '"') double = false;
      else if (ch === "\\" || ch === "`") return [original];
      else if (ch === "$" && (source.charAt(index + 1) === "(" || source.charAt(index + 1) === "{"))
        return [original];
      continue;
    }
    if (ch === "'") {
      single = true;
      continue;
    }
    if (ch === '"') {
      double = true;
      continue;
    }
    if (ch === "\\" || ch === "`") return [original];
    if (ch === "$") {
      const next = source.charAt(index + 1);
      if (next === "(" || next === "{") return [original];
      continue;
    }
    if (ch === "(" || ch === ")") return [original];
    if (ch === "<" && source.charAt(index + 1) === "<") return [original];
    if (ch === "#" && (index === 0 || /\s/.test(source.charAt(index - 1)))) return [original];
    if (ch === "\r") {
      if (source.charAt(index + 1) !== "\n") return [original];
      if (!flush(index, "\n")) return [original];
      start = index + 2;
      index++;
      continue;
    }
    if (ch === "\n") {
      if (!flush(index, "\n")) return [original];
      start = index + 1;
      continue;
    }
    if (ch === ";") {
      if (!flush(index, ";")) return [original];
      start = index + 1;
      continue;
    }
    if (ch === "&") {
      const prev = source.charAt(index - 1);
      const next = source.charAt(index + 1);
      if (next === "&") {
        if (!flush(index, "&&")) return [original];
        start = index + 2;
        index++;
        continue;
      }
      if (prev === ">" || prev === "<" || next === ">") continue;
      return [original];
    }
  }
  if (single || double) return [original];
  if (!flush(source.length, null)) return [original];
  return steps.length > 1 ? steps : [original];
}

function skipWrapperFlags(
  tokens: string[],
  start: number,
  valueFlags: ReadonlySet<string>,
): number {
  let index = start;
  while (index < tokens.length) {
    const token = tokens[index] ?? "";
    if (token === "--") return index + 1;
    if (!token.startsWith("-") || token === "-") return index;
    if (valueFlags.has(token)) {
      index += 2;
      continue;
    }
    index += 1;
  }
  return index;
}

function unwrapCommandTokens(tokens: string[], mode: "destructive" | "fact"): string[] {
  let index = 0;
  while (index < tokens.length) {
    const token = tokens[index] ?? "";
    if (ENV_ASSIGNMENT.test(token)) {
      index += 1;
      continue;
    }
    const cli = normalizeFactCli(token);
    if (cli === "sudo") {
      index = skipWrapperFlags(tokens, index + 1, SUDO_VALUE_FLAGS);
      continue;
    }
    if (cli === "env") {
      index = skipWrapperFlags(tokens, index + 1, ENV_VALUE_FLAGS);
      continue;
    }
    if (cli === "nice") {
      index = skipWrapperFlags(tokens, index + 1, NICE_VALUE_FLAGS);
      continue;
    }
    if (cli === "timeout") {
      const afterFlags = skipWrapperFlags(tokens, index + 1, TIMEOUT_VALUE_FLAGS);
      // Skip the positional <duration> argument.
      index = afterFlags < tokens.length ? afterFlags + 1 : afterFlags;
      continue;
    }
    if (cli === "stdbuf") {
      index = skipWrapperFlags(tokens, index + 1, STDBUF_VALUE_FLAGS);
      continue;
    }
    if (cli === "xargs" && mode === "destructive") {
      index = skipWrapperFlags(tokens, index + 1, XARGS_VALUE_FLAGS);
      continue;
    }
    if (SIMPLE_WRAPPERS.has(cli)) {
      index = skipWrapperFlags(tokens, index + 1, new Set());
      continue;
    }
    if (mode === "fact" && FACT_ONLY_WRAPPERS.has(cli) && index + 1 < tokens.length) {
      index = skipWrapperFlags(tokens, index + 1, new Set());
      continue;
    }
    break;
  }
  return tokens.slice(index);
}

function classifyDestructiveStage(
  stageTokens: string[],
  windows: boolean,
  depth: number,
): DestructiveApprovalKind | null {
  const tokens = unwrapCommandTokens(stageTokens, "destructive");
  const head = tokens[0];
  if (!head) return null;
  const cli = normalizeFactCli(head);
  if (cli === "") return null;

  if (DELETE_FILE_CLIS.has(cli)) return "deletes_files";
  if (IRREVERSIBLE_CLIS.has(cli) || cli.startsWith("mkfs.")) return "not_undoable";

  if (cli === "find") {
    return tokens.slice(1).includes("-delete") ? "deletes_files" : null;
  }

  if (cli === "git") {
    const subIndex = skipWrapperFlags(tokens, 1, GIT_GLOBAL_VALUE_FLAGS);
    const sub = tokens[subIndex]?.toLowerCase();
    if (sub === "clean") return "deletes_files";
    if (sub === "reset") {
      for (const arg of tokens.slice(subIndex + 1)) {
        if (arg === "--") break;
        if (arg === "--hard") return "not_undoable";
      }
      return null;
    }
    if (sub === "push") {
      for (const arg of tokens.slice(subIndex + 1)) {
        if (arg === "--") break;
        if (
          arg === "--force" ||
          arg === "--force-with-lease" ||
          arg.startsWith("--force-with-lease=") ||
          arg === "-f" ||
          /^-[A-Za-z]*f[A-Za-z]*$/.test(arg)
        ) {
          return "not_undoable";
        }
      }
      return null;
    }
    return null;
  }

  if (depth < 3 && INLINE_SHELL_CLIS.has(cli)) {
    for (let i = 1; i < tokens.length; i++) {
      const arg = tokens[i] ?? "";
      if (arg === "--") break;
      if (!arg.startsWith("-")) break;
      if (arg === "-c" || /^-[A-Za-z]*c$/.test(arg)) {
        const inner = tokens[i + 1];
        if (inner) return classifyDestructiveCommand(inner, windows, depth + 1);
        break;
      }
    }
  }

  if (depth < 3 && cli === "cmd") {
    for (let i = 1; i < tokens.length; i++) {
      const arg = (tokens[i] ?? "").toLowerCase();
      if (arg === "/c" || arg === "/k") {
        const rest = tokens.slice(i + 1);
        if (rest.length === 1 && rest[0]) {
          return classifyDestructiveCommand(rest[0], true, depth + 1);
        }
        if (rest.length > 1) {
          return classifyDestructiveStage(rest, true, depth + 1);
        }
        break;
      }
    }
  }

  if (depth < 3 && POWERSHELL_CLIS.has(cli)) {
    for (let i = 1; i < tokens.length; i++) {
      const arg = (tokens[i] ?? "").toLowerCase();
      if (arg === "-c" || arg === "-command") {
        const rest = tokens.slice(i + 1);
        if (rest.length === 1 && rest[0]) {
          return classifyDestructiveCommand(rest[0], windows, depth + 1);
        }
        if (rest.length > 1) {
          return classifyDestructiveStage(rest, windows, depth + 1);
        }
        break;
      }
    }
  }

  return null;
}

function classifyDestructiveCommand(
  command: string,
  windows: boolean,
  depth = 0,
): DestructiveApprovalKind | null {
  let found: DestructiveApprovalKind | null = null;
  for (const stage of splitShellStages(command, windows)) {
    const words =
      shellWords(stage, windows) ?? tokenizeCommand(stage, windows ? "windows" : "posix");
    const kind = classifyDestructiveStage(words, windows, depth);
    if (kind === "deletes_files") return "deletes_files";
    if (kind !== null) found = kind;
  }
  return found;
}

/**
 * Classifies genuinely destructive or irreversible approvals without tagging
 * routine shell, process_start, write_file, or run_skill_script calls.
 */
export function destructiveApprovalKind(
  approval: ApprovalPresentationFacts,
): DestructiveApprovalKind | null {
  if (approval.server !== undefined && approval.server !== null) return null;
  if (isDestructiveBuiltinTool(approval.tool)) return "not_undoable";
  if (approval.tool === "shell" || approval.tool === "process_start") {
    const command = commandTextOf(approval);
    if (command === "") return null;
    return classifyDestructiveCommand(command, approval.path_style === "windows");
  }
  return null;
}

export function isDestructiveApproval(approval: ApprovalPresentationFacts): boolean {
  return destructiveApprovalKind(approval) !== null;
}

/**
 * The high-signal cautions shown as pills on an Approval Card. Routine
 * `not_undoable` markers on ordinary shell/process/file/script calls are
 * omitted; genuinely destructive actions get a specific warning, and
 * `changes_security` / `shares_data` are always kept when recorded.
 */
export function visibleApprovalCautions(
  approval: ApprovalPresentationFacts,
): VisibleApprovalCaution[] {
  const result: VisibleApprovalCaution[] = [];
  const destructive = destructiveApprovalKind(approval);
  if (destructive !== null) result.push(destructive);
  const raw = knownCautions(approval.cautions);
  if (raw.includes("changes_security")) result.push("changes_security");
  if (raw.includes("shares_data")) result.push("shares_data");
  return result;
}

/** The host of an HTTP fill approval's pinned origin, escaped for display. */
export function httpFillHost(origin: string): string {
  try {
    return escapeControls(new URL(origin).host);
  } catch {
    return escapeControls(origin);
  }
}

// Whether an approval fills a saved Vault credential into a screen, app, or
// browser page.
export function isVaultFillApproval(
  approval: Pick<ApprovalPresentationFacts, "tool" | "arguments">,
): boolean {
  if (approval.tool === "app_type_secret") return true;
  if (
    approval.tool !== "screen_act" &&
    approval.tool !== "app_act" &&
    approval.tool !== "browser_act"
  ) {
    return false;
  }
  const secretKind = approval.tool === "browser_act" ? "fill_secret" : "type_secret";
  const actions = approval.arguments?.actions;
  if (!Array.isArray(actions)) return false;
  return actions.some(
    (action) =>
      typeof action === "object" &&
      action !== null &&
      (action as Record<string, unknown>).kind === secretKind,
  );
}

const URL_PATTERN = /\bhttps?:\/\/[^\s"'`<>()[\]{}]+/gi;

function isLocalHostname(host: string): boolean {
  const normalized = host
    .replace(/^\[|\]$/g, "")
    .replace(/\.$/, "")
    .toLowerCase();
  return (
    normalized === "" ||
    normalized === "localhost" ||
    normalized.endsWith(".localhost") ||
    normalized === "::1" ||
    normalized === "::" ||
    normalized === "0.0.0.0" ||
    /^127\./.test(normalized)
  );
}

function hostFromUrl(rawUrl: string): string | null {
  const trimmed = rawUrl.trim().replace(/[),.;:]+$/, "");
  try {
    const parsed = new URL(trimmed);
    const host = parsed.hostname
      .replace(/^\[|\]$/g, "")
      .replace(/\.$/, "")
      .toLowerCase();
    if (isLocalHostname(host)) return null;
    return escapeControls(host);
  } catch {
    return null;
  }
}

/**
 * Extracts up to 2 unique external hostnames from shell/process commands or
 * browser_navigate URLs, ignoring loopback hosts (`localhost`, `127.0.0.1`,
 * `::1`).
 */
export function externalHostsOf(approval: ApprovalPresentationFacts): string[] {
  const hosts: string[] = [];
  const push = (host: string | null) => {
    if (!host || hosts.includes(host) || hosts.length >= 2) return;
    hosts.push(host);
  };
  if (approval.tool === "browser_navigate" || approval.tool === "web_fetch") {
    const rawUrl =
      typeof approval.arguments?.url === "string"
        ? approval.arguments.url
        : unescapedRawDetail(approval);
    push(hostFromUrl(rawUrl));
    return hosts;
  }
  if (approval.tool === "shell" || approval.tool === "process_start") {
    const command = commandTextOf(approval);
    for (const match of command.matchAll(URL_PATTERN)) {
      push(hostFromUrl(match[0]));
      if (hosts.length >= 2) break;
    }
  }
  return hosts;
}

/**
 * External hostnames shown as `To <host>` pills on an Approval Card.
 * Suppresses a duplicate pill on `browser_navigate` / `web_fetch` when the
 * primary fact line already displays that exact hostname.
 */
export function visibleExternalHosts(approval: ApprovalPresentationFacts): string[] {
  const hosts = externalHostsOf(approval);
  if (
    hosts.length === 0 ||
    (approval.tool !== "browser_navigate" && approval.tool !== "web_fetch")
  ) {
    return hosts;
  }
  const shownFact = approvalFactLine(approval);
  return shownFact ? hosts.filter((host) => host !== shownFact) : hosts;
}

// Internal Neha managed storage paths (e.g. `/.neha/local/<uuid>`,
// `\.neha\local\<uuid>`, `/.neha/workspaces/...`) stay off the primary card.
const INTERNAL_MANAGED_CWD = /(?:^|[\\/])\.neha[\\/](?:local|workspaces|spaces|bots)(?:[\\/]|$)/i;
const WINDOWS_DRIVE = /^[A-Za-z]:$/;

/**
 * Formats a recorded working directory for the primary card surface: hides
 * internal `.neha/` storage paths and compacts real user folders to their last
 * 1–2 segments (e.g. `Projects / ticket-app`).
 */
export function formatApprovalCwd(cwd: string | null | undefined): string | null {
  if (typeof cwd !== "string") return null;
  const trimmed = cwd.trim();
  if (trimmed === "" || trimmed === ".") return null;
  if (INTERNAL_MANAGED_CWD.test(trimmed)) return null;
  const segments = trimmed.split(/[\\/]+/).filter((part) => part !== "" && part !== ".");
  if (segments.length === 0) return trimmed === "/" ? "/" : null;
  const withoutDrive =
    segments.length > 1 && WINDOWS_DRIVE.test(segments[0] ?? "") ? segments.slice(1) : segments;
  const shown = withoutDrive.slice(-2).map((segment) => escapeControls(segment));
  return shown.join(" / ");
}

const SECRET_ACTION_TOOLS = new Set(["screen_act", "app_act", "app_type_secret"]);

function localizeRawDetailClauses(tool: string, text: string, external: boolean): string {
  let out = text.replace(/… \((\d+) bytes omitted\) …/g, (_match, count: string) =>
    t("tool.summary.bytesOmitted", { count }),
  );
  if (!external && SECRET_ACTION_TOOLS.has(tool)) {
    if (tool === "app_type_secret") {
      out = out.replace(
        /^type secret "([^"]+)" \(([^)]+)\) into (.+)$/,
        (_match, entry: string, field: string, target: string) =>
          t("tool.summary.typeSecretFieldInto", { entry, field, target: target.trim() }),
      );
      out = out.replace(
        /^type secret "([^"]+)" into (.+)$/,
        (_match, entry: string, target: string) =>
          t("tool.summary.typeSecretInto", { entry, target: target.trim() }),
      );
    }
    out = out.replace(
      /type secret "([^"]+)" \(([^)]+)\)/g,
      (_match, entry: string, field: string) => t("tool.summary.typeSecretField", { entry, field }),
    );
    out = out.replace(/type secret "([^"]+)"/g, (_match, entry: string) =>
      t("tool.summary.typeSecret", { entry }),
    );
  }
  if (!external && (tool === "app_act" || tool === "app_observe")) {
    const formatMode = (key: MessageKey) => {
      const label = t(key);
      return label.startsWith("（") ? label : ` ${label}`;
    };
    out = out
      .replace(/ \(background\)(?=$| · )/, () => formatMode("tool.summary.mode.background"))
      .replace(/ \(foreground\)(?=$| · )/, () => formatMode("tool.summary.mode.foreground"))
      .replace(/ \(with screenshot\)(?=$| · )/, () =>
        formatMode("tool.summary.mode.withScreenshot"),
      )
      .replace(/ \(background view\)(?=$| · )/, () =>
        formatMode("tool.summary.mode.backgroundView"),
      );
  }
  return localizeAppActionFallback(tool, out, external) ?? out;
}

/**
 * Clean raw command or summary text for the expanded `<pre>` detail block,
 * stripping any redundant leading `<tool>:` or `<toolLabel>:`/`<toolLabel>：`
 * prefix and any duplicate trailing ` (in <cwd>)` suffix.
 */
export function rawApprovalDetail(
  approval: Pick<ApprovalPresentationFacts, "tool" | "summary" | "cwd" | "server">,
  toolLabel: string,
): string {
  const raw = (approval.summary ?? "").trim();
  if (raw === "") return "";
  const external = approval.server !== undefined && approval.server !== null;
  const escaped = escapeControls(raw);
  let body = stripRecordedCwdSuffix(escaped, approval.cwd);
  if (!external && body === `${approval.tool} on this Computer`) {
    return t("tool.summary.computer", { tool: toolLabel });
  }
  if (!external) {
    const prefixes = [`${approval.tool}:`, `${toolLabel}:`, `${toolLabel}：`];
    for (const prefix of prefixes) {
      if (prefix.length > 1 && body.startsWith(prefix)) {
        body = body.slice(prefix.length).trim();
        break;
      }
    }
  } else {
    const newline = body.indexOf("\n");
    if (newline > 0) {
      const firstLine = body.slice(0, newline).trim();
      const escapedTool = escapeControls(approval.tool);
      if (firstLine.endsWith(`: ${escapedTool}`)) {
        body = body.slice(newline + 1).trim();
      }
    }
  }
  if (hidesInternalAppSummary(approval.tool, body, external)) return toolLabel;
  return localizeRawDetailClauses(approval.tool, body, external);
}

const SCRIPT_FILE_EXT = /\.(?:cjs|mjs|js|ts|py|sh|ps1|bat|cmd)$/i;
const SCRIPT_INTERPRETERS = new Set([
  "node",
  "python",
  "python3",
  "bash",
  "sh",
  "zsh",
  "pwsh",
  "powershell",
  "ruby",
  "perl",
  "bun",
  "deno",
  "tsx",
  "ts-node",
  "cmd",
]);
const INTERPRETER_INLINE_FLAGS = new Set(["-e", "--eval", "-p", "--print", "-c", "-m", "-command"]);
const INTERPRETER_VALUE_FLAGS = new Set([
  "-r",
  "--require",
  "--import",
  "--env-file",
  "--conditions",
  "--loader",
  "-I",
  "-W",
  "-X",
  "--config",
  "-o",
]);

function isScriptInterpreter(cli: string): boolean {
  return SCRIPT_INTERPRETERS.has(cli) || /^python\d+(?:\.\d+)*$/.test(cli);
}
const FACT_SUBCOMMAND_CLIS = new Set([
  "git",
  "npm",
  "pnpm",
  "yarn",
  "bun",
  "cargo",
  "docker",
  "kubectl",
  "gh",
  "uv",
  "pip",
  "pip3",
  "brew",
  "apt",
  "apt-get",
  "systemctl",
  "neha",
  "go",
  "just",
  "make",
]);
const FACT_RUN_SCRIPT_CLIS = new Set(["npm", "pnpm", "yarn", "bun"]);
const FACT_RECOGNIZABLE_CLIS = new Set([
  "dsh",
  "codex",
  "claude",
  "pi",
  "opencode",
  "agy",
  "pytest",
  "vitest",
  "jest",
  "playwright",
  "eslint",
  "biome",
  "tsc",
  "ruff",
  "mypy",
  "rustc",
  "node",
  "deno",
  "python",
  "python3",
  "ruby",
  "perl",
  "curl",
  "wget",
  "ssh",
  "scp",
  "rsync",
  "tar",
  "zip",
  "unzip",
  "rg",
  "grep",
  "find",
  "ls",
  "cat",
  "head",
  "tail",
  "cp",
  "mv",
  "rm",
  "mkdir",
  "rmdir",
  "chmod",
  "chown",
  "kill",
  "pkill",
  "killall",
  "powershell",
  "pwsh",
  "cmd",
]);

function basenameOfPath(path: string): string | null {
  const trimmed = path.trim();
  if (trimmed === "") return null;
  if (trimmed === "/" || trimmed === ".") return trimmed;
  const parts = trimmed.split(/[\\/]+/).filter((part) => part !== "");
  const last = parts.pop();
  return last ? escapeControls(last) : null;
}

function tokenizeCommand(command: string, pathStyle?: Approval["path_style"] | null): string[] {
  const words = shellWords(command, pathStyle === "windows");
  if (words !== null && words.length > 0) return words;
  return command
    .trim()
    .split(/\s+/)
    .map((token) => token.replace(/^["']|["']$/g, ""))
    .filter(Boolean);
}

function normalizeFactCli(token: string): string {
  const base = token.split(/[\\/]/).pop() ?? "";
  return base.toLowerCase().replace(/\.(?:exe|cmd|bat)$/, "");
}

function shellCommandFact(
  command: string,
  pathStyle?: Approval["path_style"] | null,
): string | null {
  const trimmed = command.trim();
  if (trimmed === "") return null;
  const tokens = tokenizeCommand(trimmed, pathStyle);
  if (tokens.length === 0) return null;

  const rest = unwrapCommandTokens(tokens, "fact");
  const head = rest[0];
  if (!head) return null;

  // Extract a script filename only when it is the command head itself
  // (`./deploy.sh`, `dsh-milestones.cjs`) or the first non-flag script argument
  // of a recognized interpreter — never from unrelated commands like `rm` or `cat`.
  if (!head.startsWith("-") && !/^https?:\/\//i.test(head) && SCRIPT_FILE_EXT.test(head)) {
    const name = basenameOfPath(head);
    if (name) return name;
  }

  const cli = normalizeFactCli(head);
  if (cli === "") return null;

  if (isScriptInterpreter(cli)) {
    let argIndex = 1;
    if ((cli === "bun" || cli === "deno") && rest[argIndex] === "run") {
      argIndex += 1;
    }
    while (argIndex < rest.length) {
      const arg = rest[argIndex] ?? "";
      if (arg === "--") {
        argIndex += 1;
        break;
      }
      if (cli === "cmd" && /^\/[a-z]$/i.test(arg)) {
        argIndex += 1;
        continue;
      }
      const lower = arg.toLowerCase();
      if (INTERPRETER_INLINE_FLAGS.has(lower)) {
        argIndex = rest.length;
        break;
      }
      if (INTERPRETER_VALUE_FLAGS.has(arg)) {
        argIndex += 2;
        continue;
      }
      if (arg.startsWith("-")) {
        argIndex += 1;
        continue;
      }
      break;
    }
    const candidate = rest[argIndex];
    if (
      candidate &&
      !candidate.startsWith("-") &&
      !candidate.startsWith("@") &&
      !/^https?:\/\//i.test(candidate) &&
      SCRIPT_FILE_EXT.test(candidate)
    ) {
      const name = basenameOfPath(candidate);
      if (name) return name;
    }
  }

  if (FACT_SUBCOMMAND_CLIS.has(cli)) {
    const second = rest[1];
    if (second && !second.startsWith("-") && SUBCOMMAND_WORD.test(second)) {
      if (FACT_RUN_SCRIPT_CLIS.has(cli) && second === "run") {
        const script = rest[2];
        if (script && !script.startsWith("-") && SUBCOMMAND_WORD.test(script)) {
          return escapeControls(`${cli} run ${script}`);
        }
      }
      if (cli === "docker" && second === "compose") {
        const action = rest[2];
        if (action && !action.startsWith("-") && SUBCOMMAND_WORD.test(action)) {
          return escapeControls(`docker compose ${action}`);
        }
      }
      return escapeControls(`${cli} ${second}`);
    }
    return escapeControls(cli);
  }

  if (FACT_RECOGNIZABLE_CLIS.has(cli)) {
    return escapeControls(cli);
  }

  return null;
}

function secretEntryNameOf(approval: ApprovalPresentationFacts): string | null {
  const argEntry = approval.arguments?.entry;
  if (typeof argEntry === "string" && argEntry.trim() !== "") {
    return escapeControls(argEntry.trim());
  }
  const actions = approval.arguments?.actions;
  if (Array.isArray(actions)) {
    for (const action of actions) {
      const kind =
        typeof action === "object" && action !== null
          ? (action as Record<string, unknown>).kind
          : undefined;
      if (kind === "type_secret" || kind === "fill_secret") {
        const entry = (action as Record<string, unknown>).entry;
        if (typeof entry === "string" && entry.trim() !== "") {
          return escapeControls(entry.trim());
        }
      }
    }
  }
  const match = (approval.summary ?? "").match(/\b(?:type|fill) secret "([^"]+)"/);
  return match?.[1] ? escapeControls(match[1]) : null;
}

function mcpServerNameOf(approval: ApprovalPresentationFacts): string {
  const scope = approval.lasting_scope;
  if (scope && typeof scope === "object" && "server" in scope && scope.server?.server) {
    return escapeControls(scope.server.server);
  }
  const summary = (approval.summary ?? "").trim();
  const firstLine = summary.split("\n", 1)[0]?.trim() ?? "";
  // Computer MCP headers are formatted as `computer:<server>: <tool>` with no
  // space immediately after `computer:`, whereas a Space MCP server literally
  // named `computer` formats as `computer: <tool>`.
  const isComputerPrefix = firstLine.startsWith("computer:") && !firstLine.startsWith("computer: ");
  const searchFrom = isComputerPrefix ? "computer:".length : 0;
  const colon = firstLine.indexOf(":", searchFrom);
  if (colon > searchFrom) {
    const prefix = firstLine.slice(0, colon).trim();
    if (prefix !== "" && prefix !== approval.tool) return escapeControls(prefix);
  }
  return escapeControls(approval.server ?? "");
}

function approvalFactInfo(
  approval: ApprovalPresentationFacts,
): { text: string; specific: boolean } | null {
  if (approval.server !== undefined && approval.server !== null) {
    const serverName = mcpServerNameOf(approval);
    const toolName = escapeControls(approval.tool);
    return {
      text: serverName ? `${serverName} · ${toolName}` : toolName,
      specific: true,
    };
  }

  if (isVaultFillApproval(approval)) {
    const entry = secretEntryNameOf(approval);
    return entry ? { text: entry, specific: true } : null;
  }

  if (FILE_TOOLS.has(approval.tool)) {
    const rawPath =
      typeof approval.arguments?.path === "string"
        ? approval.arguments.path
        : unescapedRawDetail(approval);
    if (rawPath !== `${approval.tool} on this Computer`) {
      const name = basenameOfPath(rawPath);
      if (name) return { text: name, specific: true };
    }
    return null;
  }

  if (approval.tool === "run_skill_script") {
    const skill =
      typeof approval.arguments?.skill === "string" ? approval.arguments.skill.trim() : "";
    const script =
      typeof approval.arguments?.script === "string" ? approval.arguments.script.trim() : "";
    if (skill && script) {
      return { text: `${escapeControls(skill)} · ${escapeControls(script)}`, specific: true };
    }
    const scope = approval.lasting_scope;
    if (scope && typeof scope === "object" && "script" in scope) {
      return {
        text: `${escapeControls(scope.script.skill)} · ${escapeControls(scope.script.script)}`,
        specific: true,
      };
    }
    const detail = unescapedRawDetail(approval);
    if (detail !== "" && detail !== "run_skill_script on this Computer") {
      const slash = detail.match(/^([^/\s]+)\s*\/\s*(.+)$/);
      if (slash?.[1] && slash[2]) {
        return {
          text: `${escapeControls(slash[1].trim())} · ${escapeControls(slash[2].trim())}`,
          specific: true,
        };
      }
      return { text: escapeControls(detail), specific: true };
    }
    return null;
  }

  if (approval.tool === "browser_navigate" || approval.tool === "web_fetch") {
    const rawUrl =
      typeof approval.arguments?.url === "string"
        ? approval.arguments.url
        : unescapedRawDetail(approval);
    const host = hostFromUrl(rawUrl);
    return host ? { text: host, specific: true } : null;
  }

  if (approval.tool === "transfer_file") {
    const candidate = [
      approval.arguments?.path,
      approval.arguments?.source,
      approval.arguments?.src,
      approval.arguments?.destination,
      approval.arguments?.dest,
      approval.arguments?.file,
    ].find((value): value is string => typeof value === "string" && value.trim() !== "");
    const rawPath = candidate ?? unescapedRawDetail(approval);
    if (
      rawPath !== "" &&
      rawPath !== "transfer_file on this Computer" &&
      rawPath !== "transfer_file"
    ) {
      const name = basenameOfPath(rawPath);
      if (name) return { text: name, specific: true };
    }
    return null;
  }

  if (approval.tool === "shell" || approval.tool === "process_start") {
    const extracted = shellCommandFact(commandTextOf(approval), approval.path_style);
    if (extracted !== null) return { text: extracted, specific: true };
    return {
      text: t(
        approval.tool === "process_start"
          ? "approval.fact.backgroundRun"
          : "approval.fact.runCommand",
      ),
      specific: false,
    };
  }

  return null;
}

/**
 * Deterministic, concise 1-line fact for an Approval Card's primary surface.
 */
export function approvalFactLine(approval: ApprovalPresentationFacts): string | null {
  return approvalFactInfo(approval)?.text ?? null;
}

/**
 * Whether `approvalFactLine` extracted a specific, readable target (not just a
 * generic fallback label).
 */
export function hasReadableApprovalFact(approval: ApprovalPresentationFacts): boolean {
  return approvalFactInfo(approval)?.specific === true;
}

// A shell command that reads a secret, a credential store, or the environment
// stays open even under a routine rule reason: a friendly Bot note must not
// hide it behind folded details.
const SENSITIVE_SHELL_COMMAND =
  /\b(?:printenv|env|set|credentials|secrets)\b|(?:^|[^A-Za-z0-9_])(?:\.ssh|\.env|\.aws|\.gnupg|\.npmrc|\.pypirc|\.netrc|id_rsa|id_ed25519)(?:[^A-Za-z0-9_]|$)|\/etc\/shadow\b/i;

// Sensitive credential or secret file paths on file or transfer tools.
const SENSITIVE_FILE_PATH =
  /(?:^|[\\/\s"'])(?:\.ssh|\.env(?:\.[^\\/\s"']*)?|\.aws|\.gnupg|\.npmrc|\.pypirc|\.netrc|id_rsa|id_ed25519)(?:$|[\\/\s"'.:])|(?:^|[\s"'])\/etc\/shadow(?:$|[\s"'])/i;

// Approval reasons that cross a security boundary and always show full details.
const HIGH_RISK_REASONS: ReadonlySet<string> = new Set([
  "ssh_action",
  "cross_computer_pivot",
  "space_management",
]);

/**
 * Whether an approval targets sensitive shell environment/credential commands
 * or sensitive file paths (`.ssh`, `.env`, `.aws`, `.gnupg`, `.npmrc`,
 * `.pypirc`, `.netrc`, `id_rsa`, `id_ed25519`, `/etc/shadow`).
 */
export function hasSensitiveTarget(approval: ApprovalPresentationFacts): boolean {
  if (approval.server !== undefined && approval.server !== null) return false;
  if (approval.tool === "shell" || approval.tool === "process_start") {
    const command = commandTextOf(approval);
    return command !== "" && SENSITIVE_SHELL_COMMAND.test(command);
  }
  if (FILE_TOOLS.has(approval.tool)) {
    const rawPath =
      typeof approval.arguments?.path === "string"
        ? approval.arguments.path
        : unescapedRawDetail(approval);
    return rawPath !== "" && SENSITIVE_FILE_PATH.test(rawPath);
  }
  if (approval.tool === "transfer_file") {
    const candidates = [
      approval.arguments?.path,
      approval.arguments?.source,
      approval.arguments?.src,
      approval.arguments?.destination,
      approval.arguments?.dest,
      approval.arguments?.file,
    ].filter((value): value is string => typeof value === "string" && value.trim() !== "");
    if (candidates.length > 0) {
      return candidates.some((candidate) => SENSITIVE_FILE_PATH.test(candidate));
    }
    const fallback = unescapedRawDetail(approval);
    return fallback !== "" && SENSITIVE_FILE_PATH.test(fallback);
  }
  return false;
}

/**
 * Authoritative high-risk predicate shared by default detail disclosure and
 * headline attribution. Routine actions stay folded and calm; genuine security
 * traps, destructive commands, sensitive targets, boundary crossings, and
 * opaque calls never hide behind collapsed details or an unattributed headline.
 */
export function isHighRiskApproval(
  approval: ApprovalPresentationFacts,
  intent: string | null = approvalIntent(approval),
): boolean {
  if (approval.outgoing_draft !== undefined && approval.outgoing_draft !== null) return true;
  if (isVaultFillApproval(approval)) return true;
  if (isDestructiveApproval(approval)) return true;
  if (hasSensitiveTarget(approval)) return true;
  const cautions = visibleApprovalCautions(approval);
  if (cautions.includes("changes_security") || cautions.includes("shares_data")) return true;
  if (
    Array.isArray(approval.cautions) &&
    approval.cautions.some((caution) => !CAUTIONS.has(caution as Caution))
  ) {
    return true;
  }
  if (approval.ambiguous === true) return true;
  if (typeof approval.reason === "string" && HIGH_RISK_REASONS.has(approval.reason)) return true;
  if (approval.reason === "review") {
    if (
      (approval.server === undefined || approval.server === null) &&
      (approval.tool === "shell" || approval.tool === "process_start")
    ) {
      const command = commandTextOf(approval);
      if (command !== "" && hasUnsafeShellSyntax(command, approval.path_style === "windows")) {
        return true;
      }
    }
    if (externalHostsOf(approval).length > 0) return true;
    if (intent === null) return true;
  }
  if (
    (approval.server === undefined || approval.server === null) &&
    approval.tool === "screen_act" &&
    intent === null
  ) {
    return true;
  }
  if (intent === null && !hasReadableApprovalFact(approval)) return true;
  return false;
}

/**
 * Whether an Approval Card expands raw command and path details by default.
 * High-risk and opaque cards always start open; MCP cards carrying a multi-line
 * parameter summary also open by default so reviewers see what arguments will
 * be sent without an extra click.
 */
export function shouldShowDetailsByDefault(
  approval: ApprovalPresentationFacts,
  intent: string | null = approvalIntent(approval),
): boolean {
  if (isHighRiskApproval(approval, intent)) return true;
  if (
    approval.server !== undefined &&
    approval.server !== null &&
    (approval.summary ?? "").trim().includes("\n")
  ) {
    return true;
  }
  return false;
}

// The browser preference for showing a low-risk card's real command. It is
// personal UI state, never the record itself.
export const APPROVAL_EXPAND_DETAILS_KEY = "neha.approval.expandDetails";

// A personal, local reminder: the first AppAccess answer retires the three
// reassurances on later cards. It is not an authorization and never reaches
// the Space; the recorded decision remains the only authority.
export const APP_ACCESS_INTRO_SEEN_KEY = "neha.appAccessIntroSeen";

export function readAppAccessIntroSeen(): boolean {
  try {
    return localStorage.getItem(APP_ACCESS_INTRO_SEEN_KEY) === "true";
  } catch {
    return false;
  }
}

export function rememberAppAccessIntroSeen(): void {
  try {
    localStorage.setItem(APP_ACCESS_INTRO_SEEN_KEY, "true");
  } catch {
    // Storage can refuse writes; the current card still dismisses its intro.
  }
}

// The remembered fold preference, folded by default when storage is absent.
export function readApprovalExpandDetails(): boolean {
  try {
    return localStorage.getItem(APPROVAL_EXPAND_DETAILS_KEY) === "true";
  } catch {
    return false;
  }
}

// Remembers the reader's choice for later low-risk cards and reloads.
export function rememberApprovalExpandDetails(expanded: boolean): void {
  try {
    localStorage.setItem(APPROVAL_EXPAND_DETAILS_KEY, expanded ? "true" : "false");
  } catch {
    // Storage can refuse writes; the card's own toggle still works.
  }
}

// What an Always allow would cover, as far as this page can tell without the
// Space's own words: the action's arguments first, else its summary. It follows
// the Space's derivation, so it too gives up on a path that is blank or leaves
// the Workspace. A raw path is trimmed once, at the boundary where the Model
// typed it, exactly as the Space does; a component that survives that trim
// keeps every character it was given, so `logs ` stays `logs `.
export function localScope(approval: Approval): Scope | null {
  if (approval.reason === "app_access" || approval.reason === "app_foreground") return null;
  if (approval.tool === "shell") {
    const raw =
      typeof approval.arguments?.command === "string"
        ? approval.arguments.command
        : detailOf(approval);
    const prefix = shellScopePrefix(raw, approval.path_style);
    return prefix ? { key: "approval.scope.shell", params: { prefix } } : null;
  }
  if (FILE_TOOLS.has(approval.tool)) {
    const raw =
      typeof approval.arguments?.path === "string" ? approval.arguments.path : detailOf(approval);
    if (raw === null || (raw.trim() === "" && raw !== "")) return null;
    const derived = raw.trim() === "" ? "." : lexical(raw.trim());
    if (derived.split("/").some((part) => part === ".." || (part !== "" && part.trim() === "")))
      return null;
    const parent = parentOf(derived);
    return parent === "." ? { key: "approval.scope.root", params: {} } : scopeFiles(parent);
  }
  return null;
}

// The shell prefix a local fallback may show: normalized first word, with the
// subcommand for the CLIs that need one, and nothing for a dangerous first
// word, environment assignment, or compound form. It mirrors the Space's
// derivation for records that predate the recorded scope fields.
function shellScopePrefix(raw: string | null, pathStyle: Approval["path_style"]): string | null {
  if (raw === null) return null;
  const command = raw.trim();
  if (command === "") return null;
  if (command.includes("\n") || command.includes("\r")) return null;
  const windows = pathStyle === "windows";
  if (hasUnsafeShellSyntax(command, windows)) return null;
  const words = shellWords(command, windows);
  if (!words) return null;
  const [firstWord, secondWord, thirdWord] = words;
  if (firstWord === undefined) return null;
  if (ENV_ASSIGNMENT.test(firstWord)) return null;
  const first = normalizedCommandWord(firstWord, windows);
  if (!first || isHighRiskFirstWord(first)) return null;
  if (first === "docker") {
    const subcommand = secondWord;
    if (!subcommand || subcommand.startsWith("-") || !SUBCOMMAND_WORD.test(subcommand)) {
      return null;
    }
    if (subcommand === "compose") {
      const action = thirdWord;
      if (!action || action.startsWith("-") || !SUBCOMMAND_WORD.test(action)) return null;
      return `${first} compose ${action}`;
    }
    return `${first} ${subcommand}`;
  }
  if (first === "neha") {
    const family = secondWord;
    const subcommand = thirdWord;
    if (
      !family ||
      family.startsWith("-") ||
      !SUBCOMMAND_WORD.test(family) ||
      !subcommand ||
      subcommand.startsWith("-") ||
      !SUBCOMMAND_WORD.test(subcommand)
    ) {
      return null;
    }
    return `${first} ${family} ${subcommand}`;
  }
  if (SUBCOMMAND_CLIS.has(first)) {
    const subcommand = secondWord;
    if (!subcommand || subcommand.startsWith("-") || !SUBCOMMAND_WORD.test(subcommand)) {
      return null;
    }
    return `${first} ${subcommand}`;
  }
  return first;
}

// Normalizes the first shell word as the Space does: basename, lowercase,
// trailing `.exe` removed, then a trailing version suffix such as `3.12`.
function normalizedCommandWord(word: string, windows: boolean): string | null {
  const base = windows ? (word.split(/[\\/]/).pop() ?? "") : (word.split("/").pop() ?? "");
  let normalized = base.toLowerCase();
  if (normalized.endsWith(".exe")) normalized = normalized.slice(0, -4);
  const version = normalized.match(/^(.*?)([0-9][0-9.]*)$/);
  if (version?.[1] !== undefined) normalized = version[1];
  return normalized === "" ? null : normalized;
}

function isHighRiskFirstWord(word: string): boolean {
  return (
    HIGH_RISK_FIRST_WORDS.has(word) ||
    word.startsWith("python") ||
    word.startsWith("powershell") ||
    word.startsWith("start-")
  );
}

// Whether one shell text carries an unquoted operator, a command substitution,
// an unquoted redirection, a newline, or an unbalanced quote. Quoted operators
// stay text; a backslash escapes the next character outside single quotes on
// POSIX shells.
function hasUnsafeShellSyntax(command: string, windows: boolean): boolean {
  let single = false;
  let double = false;
  for (let index = 0; index < command.length; index++) {
    const character = command.charAt(index);
    if (single) {
      if (character === "'") single = false;
      continue;
    }
    if (double) {
      if (!windows && character === "\\" && index + 1 < command.length) {
        index++;
        continue;
      }
      if (character === '"') {
        double = false;
        continue;
      }
      if (character === "`" || (character === "$" && command.charAt(index + 1) === "(")) {
        return true;
      }
      continue;
    }
    if (character === "'") {
      single = true;
      continue;
    }
    if (character === '"') {
      double = true;
      continue;
    }
    if (!windows && character === "\\" && index + 1 < command.length) {
      index++;
      continue;
    }
    if (
      character === ";" ||
      character === "&" ||
      character === "|" ||
      character === ">" ||
      character === "<" ||
      character === "(" ||
      character === ")" ||
      character === "`" ||
      character === "\n" ||
      character === "\r" ||
      (character === "$" && command.charAt(index + 1) === "(")
    ) {
      return true;
    }
  }
  return single || double;
}

// Splits one shell command into words, keeping quoted text whole.
function shellWords(command: string, windows: boolean): string[] | null {
  const words: string[] = [];
  let current = "";
  let started = false;
  let single = false;
  let double = false;
  for (let index = 0; index < command.length; index++) {
    const character = command.charAt(index);
    if (single) {
      if (character === "'") single = false;
      else current += character;
      started = true;
      continue;
    }
    if (double) {
      if (!windows && character === "\\" && index + 1 < command.length) {
        index++;
        current += command.charAt(index);
      } else if (character === '"') {
        double = false;
      } else {
        current += character;
      }
      started = true;
      continue;
    }
    if (character === "'") {
      single = true;
      started = true;
      continue;
    }
    if (character === '"') {
      double = true;
      started = true;
      continue;
    }
    if (!windows && character === "\\" && index + 1 < command.length) {
      index++;
      current += command.charAt(index);
      started = true;
      continue;
    }
    if (/\s/.test(character)) {
      if (started) {
        words.push(current);
        current = "";
        started = false;
      }
      continue;
    }
    current += character;
    started = true;
  }
  if (single || double) return null;
  if (started) words.push(current);
  return words;
}

function scopeFiles(path: string): Scope {
  return { key: "approval.scope.files", params: { path } };
}

// The directory a path sits in: "." for a bare name, "/" at the root.
export function parentOf(path: string): string {
  const cut = path.lastIndexOf("/");
  if (cut < 0) return ".";
  if (cut === 0) return "/";
  return path.slice(0, cut);
}

// A path as the machine reads it: "." steps and doubled separators removed.
function lexical(path: string): string {
  const parts = path.split("/").filter((part) => part !== "" && part !== ".");
  const joined = parts.join("/");
  if (joined === "") return path.startsWith("/") ? "/" : ".";
  return (path.startsWith("/") ? "/" : "") + joined;
}

// The summary names the action after its tool, as in "write_file: logs/out.txt".
// Any other summary is prose for the User, not a path or a command.
function detailOf(approval: Approval): string | null {
  const summary = approval.summary.trim();
  const prefix = `${approval.tool}:`;
  const detail = summary.startsWith(prefix) ? summary.slice(prefix.length).trim() : "";
  return detail || null;
}
