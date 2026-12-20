// A Chat's approval cards: their order, the ones a read keeps, the offer
// the page gives each one time to answer, and the event that asks.

import type {
  Approval,
  ApprovalAudienceView,
  ApprovalReason,
  ApprovalScope,
  Caution,
  GroupApproval,
  RecordEvent,
} from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { compareSeq } from "@/shared/lib/primitives";
import { approvalIntent } from "./approvalIntent";
import { readOutgoingDraft, readOutgoingDraftValues } from "./outgoingDraft";

// Approvals arrive in order of their identifiers, which carry the time.
export function byApproval(left: Approval, right: Approval): number {
  return left.approval.localeCompare(right.approval);
}

// The Group audience projection has a Conversation where a complete Approval
// has a Chat. The shape itself is the authority for which one the Space sent.
export function isAudienceApproval(card: GroupApproval): card is ApprovalAudienceView {
  return "conversation" in card;
}

export function approvalConversation(card: GroupApproval): string {
  return isAudienceApproval(card) ? card.conversation : card.chat;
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
]);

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
  const arguments_ = data.arguments;
  if (arguments_ !== null && typeof arguments_ === "object" && !Array.isArray(arguments_)) {
    card.arguments = arguments_ as Record<string, unknown>;
  }
  // The cautions the Space named. A record written before the cautions list
  // carried `undoable` instead, and a catch-up replay can still send one: the
  // old `no` is the not-undoable caution and `unknown` names none. A caution
  // this client does not know is dropped.
  const cautions = knownCautions(data.cautions);
  // A record written before the cautions list carries `undoable` instead; the
  // generated full payload does not name that retired key.
  const legacy = data as { undoable?: unknown };
  card.cautions = cautions.length > 0 ? cautions : legacyCautions(legacy.undoable);
  card.cwd = text("cwd");
  if (data.path_style === "posix" || data.path_style === "windows") {
    card.path_style = data.path_style;
  }
  // The Space names the server by identifier; a card treats a tool as the
  // server's when the record says so, whatever the tool is called.
  card.server = text("server");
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
  // Auto review was chosen but no review Model was usable, so the card asks
  // the User directly. Older Spaces omit the field.
  if ((data as { review_unavailable?: unknown }).review_unavailable === true) {
    card.review_unavailable = true;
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
  const view: ApprovalAudienceView = {
    approval,
    conversation,
    bot,
    tool,
    cautions: knownCautions(data.cautions),
    waiting_on: waitingOn,
    decided: data.decided === true ? true : data.decided === false ? false : null,
    can_answer: data.can_answer === true,
  };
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
  if ((data as { review_unavailable?: unknown }).review_unavailable === true) {
    (view as unknown as { review_unavailable?: boolean }).review_unavailable = true;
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
const FILE_TOOLS = new Set(["read_file", "write_file", "list_files"]);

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
const LONG_SUMMARY = 240;
const LONG_LINES = 3;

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

// The only reasons whose card may still fold its real command. Every other
// reason — review, first-screen use, first-app control, a cross-computer
// pivot, an SSH action, Space management, or a reason a later build adds —
// keeps the real command open regardless of the reader's fold preference.
const LOW_RISK_REASONS: ReadonlySet<string> = new Set(["policy", "rule"]);

// A shell command that reads a secret, a credential store, or the environment
// stays open even under a policy or rule reason: a friendly Bot note must not
// hide it behind the fold preference.
const SENSITIVE_SHELL_COMMAND =
  /\b(?:printenv|env|set|credentials|secrets)\b|(?:^|[^A-Za-z0-9_])(?:\.ssh|\.env|\.aws|\.gnupg|\.npmrc|\.pypirc|\.netrc|id_rsa|id_ed25519)(?:[^A-Za-z0-9_]|$)|\/etc\/shadow\b/i;

// The card facts that decide whether a real command stays open.
export interface ApprovalRiskFacts {
  tool: string;
  server?: string | null;
  arguments?: Record<string, unknown> | null;
  reason?: string | null;
  ambiguous?: boolean | null;
  cautions?: Caution[] | null;
  outgoing_draft?: unknown;
}

function sensitiveShellCommand(arguments_: ApprovalRiskFacts["arguments"]): boolean {
  const command = arguments_?.command;
  return typeof command === "string" && SENSITIVE_SHELL_COMMAND.test(command);
}

/**
 * Whether an Approval Card must show the real command regardless of the
 * reader's fold preference. Only a non-ambiguous "policy" or "rule" action
 * with no caution, no screen action, no outgoing draft, no sensitive shell
 * command, and a trustworthy model intent may fold.
 */
export function isHighRiskApproval(
  approval: ApprovalRiskFacts,
  intent: string | null = approvalIntent(approval),
): boolean {
  if (approval.outgoing_draft !== undefined && approval.outgoing_draft !== null) return true;
  // Check the raw list before filtering: a caution this client does not know
  // is still the Space saying the action is risky.
  if (Array.isArray(approval.cautions) && approval.cautions.length > 0) return true;
  if (typeof approval.reason !== "string" || !LOW_RISK_REASONS.has(approval.reason)) return true;
  if (approval.ambiguous === true) return true;
  if (approval.tool === "screen_act") return true;
  if (approval.tool === "shell" && sensitiveShellCommand(approval.arguments)) return true;
  return intent === null;
}

// The browser preference for showing a low-risk card's real command. It is
// personal UI state, never the record itself.
export const APPROVAL_EXPAND_DETAILS_KEY = "neha.approval.expandDetails";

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

// The cautions a caught-up event names in the vocabulary written before the
// cautions list. A live or catch-up frame can still carry `undoable` from a
// Space the update has not restarted, and the old `no` means the action
// cannot be undone; `unknown` names no caution, because the card never says
// the undoability is unknown.
export function legacyCautions(undoable: unknown): Caution[] {
  return undoable === "no" ? ["not_undoable"] : [];
}

// What an Always allow would cover, as far as this page can tell without the
// Space's own words: the action's arguments first, else its summary. It follows
// the Space's derivation, so it too gives up on a path that is blank or leaves
// the Workspace. A raw path is trimmed once, at the boundary where the Model
// typed it, exactly as the Space does; a component that survives that trim
// keeps every character it was given, so `logs ` stays `logs `.
export function localScope(approval: Approval): Scope | null {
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

// Whether a summary is long enough to start folded: the Space bounds the
// summary it sends, and a long one starts collapsed so the card stays short.
export function isLongSummary(summary: string): boolean {
  return summary.length > LONG_SUMMARY || summary.split("\n").length > LONG_LINES;
}
