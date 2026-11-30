import type { Approval, Caution } from "@/shared/api/wire";
import type { MessageKey } from "@/shared/i18n";

// The tools whose Always allow covers a directory.
const FILE_TOOLS = new Set(["read_file", "write_file", "list_files"]);

// A summary longer than this, or with more lines, starts folded.
const LONG_SUMMARY = 240;
const LONG_LINES = 3;

type Scope = { key: MessageKey; params: Record<string, string> };

// Whether the User has not answered this approval. The record spells an
// unanswered card two ways — an absent answer and an empty one — so both count
// as waiting, and the Chat, its cards, and the page's expiry all read this one
// predicate.
export function isWaitingApproval(approval: Approval): boolean {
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
    const word = raw?.trim().split(/\s+/)[0];
    return word ? { key: "approval.scope.shell", params: { prefix: word } } : null;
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

// Everything but tab and newline: a carriage return or an escape sequence in
// an action is something the User should see, not a line break.
const CONTROLS =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
  /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g;

// Shows control and bidi characters as escapes, so a summary cannot mislead
// the eye about what the Bot is about to do. Tabs and newlines stay, since the
// card shows them.
export function escapeControls(text: string): string {
  return text.replace(CONTROLS, (char) => `\\u{${char.codePointAt(0)?.toString(16)}}`);
}
