// The `skill_save` Card contract as the client reads it: the Card payload, the
// state each Card message really shows, and the commands a saved or pending
// Card offers. The Space owns every validation and secret scan; the client
// reads the payload strictly enough to show a Card or its placeholder and
// never mistakes malformed input for a Skill reference.
//
// The wire shapes come from `src/generated`; this module normalizes the
// optional fields a Card omits into the values the view reads.

import type {
  Card,
  Commands,
  SkillDraftConfirmResult,
  SkillLibrary,
  SkillSaveCardState,
  SkillSaveReason,
  SkillSaveCardReference as WireSkillSaveCardReference,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";

// The kind of Card that shows a Skill save confirmation or its saved state.
export const SKILL_SAVE_CARD_KIND = "skill_save";

export type { SkillDraftConfirmResult, SkillSaveCardState, SkillSaveReason };
export type SkillSaveLibrary = SkillLibrary;

// The Card payload the client reads after validation. Optional wire fields are
// normalized to their empty values so the view never branches on presence:
// `skill` and `snapshot` stay null until the record carries them, and `updated`
// is false unless the Space said the save updated an existing Skill.
export interface SkillSaveCardReference
  extends Omit<
    WireSkillSaveCardReference,
    | "state"
    | "summary_steps"
    | "scope"
    | "script_names"
    | "reasons"
    | "skill"
    | "updated"
    | "snapshot"
  > {
  state: SkillSaveCardState;
  summary_steps: string[];
  scope: SkillSaveLibrary;
  script_names: string[];
  reasons: SkillSaveReason[];
  skill: string | null;
  updated: boolean;
  snapshot: string | null;
}

export interface SkillSaveContent {
  description?: string;
  body: string;
  scripts: { name: string; content: string }[];
}

export interface SkillDraftConfirmInput {
  draft: string;
  title: string;
  description: string;
}

// One Message as the state derivation reads it: the chronological stream with
// each Message's Card. Rows arrive in the order the Space records Messages in,
// so the array position is the stream position.
export interface SkillSaveMessageRow {
  id: string;
  card?: Card | null;
}

// What one Card Message shows after the Chat's Cards are read together.
export interface SkillSaveCardView {
  // The latest known reference for the Card's draft: a pending Card that a
  // terminal Card settled uses the terminal Card's own title, `updated`,
  // `skill`, and `snapshot`.
  reference: SkillSaveCardReference;
  state: SkillSaveCardState;
  // A terminal Card that settles an earlier pending Card is not drawn: the
  // earlier Card freezes in its original stream position instead.
  hidden: boolean;
}

const CARD_REFERENCE_KEYS = new Set([
  "state",
  "draft",
  "name",
  "title",
  "description",
  "summary_steps",
  "scope",
  "script_names",
  "reasons",
  "skill",
  "updated",
  "snapshot",
]);

const STATES = new Set<SkillSaveCardState>(["pending", "saved", "replaced", "dismissed", "undone"]);
const REASONS = new Set<SkillSaveReason>(["scripts", "external_content", "space"]);
const SCOPES = new Set<SkillSaveLibrary>(["bot", "space"]);
const TERMINAL_STATES = new Set<SkillSaveCardState>(["saved", "replaced", "dismissed", "undone"]);

const HEX_DIGEST = /^[0-9a-f]{64}$/;
// C0 and C1 controls: the card copy refuses a control character in any text
// field, matching the Space's own reader.
// biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
const CONTROL_CHARACTER = /[\u0000-\u001F\u007F-\u009F]/;
// A Skill name is 1 to 64 lowercase letters, digits, or hyphens, and neither
// begins nor ends with a hyphen. A double hyphen is refused the way the Space
// refuses it.
const SKILL_NAME = /^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/;

export const SKILL_SAVE_TITLE_MAX_CHARS = 80;
export const SKILL_SAVE_DESCRIPTION_MAX_CHARS = 1024;

const MAX_NAME_CHARS = 64;
const MAX_SUMMARY_STEPS = 5;
const MAX_SUMMARY_STEP_CHARS = 120;
const MAX_SCRIPT_NAMES = 16;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasOnlyKeys(value: Record<string, unknown>, allowed: ReadonlySet<string>): boolean {
  return Object.keys(value).every((key) => allowed.has(key));
}

function charCount(value: string): number {
  return Array.from(value).length;
}

// A bounded, non-blank card text without control characters. The count is of
// the trimmed text, as the Space checks it.
function cardText(value: unknown, max: number): value is string {
  if (typeof value !== "string") return false;
  const trimmed = value.trim();
  return trimmed !== "" && charCount(trimmed) <= max && !CONTROL_CHARACTER.test(value);
}

function validSkillName(value: string): boolean {
  return value.length <= MAX_NAME_CHARS && SKILL_NAME.test(value) && !value.includes("--");
}

// A script name is one path component the Space accepts: letters, digits,
// dots, hyphens, or underscores, with no leading or trailing dot.
function validScriptName(value: string): boolean {
  return (
    value.length > 0 &&
    value.length <= 255 &&
    value !== "." &&
    value !== ".." &&
    !value.startsWith(".") &&
    !value.endsWith(".") &&
    !value.includes("/") &&
    !value.includes("\\") &&
    /^[A-Za-z0-9._-]+$/.test(value)
  );
}

function readSummarySteps(value: unknown): string[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > MAX_SUMMARY_STEPS) return null;
  const steps: string[] = [];
  for (const entry of value) {
    if (!cardText(entry, MAX_SUMMARY_STEP_CHARS)) return null;
    steps.push(entry);
  }
  return steps;
}

function readScriptNames(value: unknown): string[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > MAX_SCRIPT_NAMES) return null;
  const names: string[] = [];
  const seen = new Set<string>();
  for (const entry of value) {
    if (typeof entry !== "string" || !validScriptName(entry) || seen.has(entry)) return null;
    seen.add(entry);
    names.push(entry);
  }
  return names;
}

function readReasons(value: unknown): SkillSaveReason[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return null;
  const reasons: SkillSaveReason[] = [];
  const seen = new Set<SkillSaveReason>();
  for (const entry of value) {
    if (typeof entry !== "string" || !REASONS.has(entry as SkillSaveReason)) return null;
    const reason = entry as SkillSaveReason;
    if (seen.has(reason)) return null;
    seen.add(reason);
    reasons.push(reason);
  }
  return reasons;
}

// The Skill save reference a Card carries, or null when the Card's input is
// not a well-formed reference. The Card carries only a summary and digests,
// never the Skill body, script sources, or credentials.
export function skillSaveCardReference(
  card: Card | null | undefined,
): SkillSaveCardReference | null {
  if (card === null || card === undefined || card.kind !== SKILL_SAVE_CARD_KIND) return null;
  if (
    card.file != null ||
    card.result != null ||
    card.csp != null ||
    card.server != null ||
    card.question != null ||
    // The Space refuses a non-app Card that names any sandbox permission,
    // even an empty list.
    card.permissions != null
  ) {
    return null;
  }
  const input = card.input;
  if (!isRecord(input) || !hasOnlyKeys(input, CARD_REFERENCE_KEYS)) return null;

  const state = input.state;
  if (typeof state !== "string" || !STATES.has(state as SkillSaveCardState)) return null;
  const draft = input.draft;
  if (typeof draft !== "string" || !HEX_DIGEST.test(draft)) return null;
  const name = input.name;
  if (typeof name !== "string" || !validSkillName(name)) return null;
  const title = input.title;
  if (!cardText(title, SKILL_SAVE_TITLE_MAX_CHARS)) return null;
  const description = input.description;
  if (!cardText(description, SKILL_SAVE_DESCRIPTION_MAX_CHARS)) return null;
  const scope = input.scope;
  if (typeof scope !== "string" || !SCOPES.has(scope as SkillSaveLibrary)) return null;
  const summary_steps = readSummarySteps(input.summary_steps);
  if (summary_steps === null) return null;
  const script_names = readScriptNames(input.script_names);
  if (script_names === null) return null;
  const reasons = readReasons(input.reasons);
  if (reasons === null) return null;

  let skill: string | null = null;
  if (input.skill !== undefined) {
    if (typeof input.skill !== "string" || input.skill.trim() === "") return null;
    skill = input.skill;
  }
  let snapshot: string | null = null;
  if (input.snapshot !== undefined) {
    if (typeof input.snapshot !== "string" || !HEX_DIGEST.test(input.snapshot)) return null;
    snapshot = input.snapshot;
  }
  let updated = false;
  if (input.updated !== undefined) {
    if (typeof input.updated !== "boolean") return null;
    updated = input.updated;
  }

  const resolvedState = state as SkillSaveCardState;
  switch (resolvedState) {
    case "pending":
      if (skill !== null || snapshot !== null || reasons.length === 0) return null;
      if (script_names.length > 0 && !reasons.includes("scripts")) return null;
      if (scope === "space" && !reasons.includes("space")) return null;
      break;
    case "saved":
      if (skill === null || snapshot === null) return null;
      break;
    case "undone":
      if (skill === null || snapshot !== null) return null;
      break;
    case "replaced":
    case "dismissed":
      if (skill !== null || snapshot !== null || updated) return null;
      break;
  }

  return {
    state: resolvedState,
    draft,
    name,
    title,
    description,
    summary_steps,
    scope: scope as SkillSaveLibrary,
    script_names,
    reasons,
    skill,
    updated,
    snapshot,
  };
}

// What the whole Chat's Skill save Cards mean together. The stream is
// chronological, so each draft's latest Card is its state; a pending Card that
// a later terminal Card settled freezes in its own Message and the later Card
// stays hidden. A pending Card that a newer pending Card with the same name
// superseded reads as replaced even when the Space's replaced Card is absent.
// Cards that are not valid Skill references are left out, so the timeline
// draws their placeholder.
export function deriveSkillSaveCards(
  rows: readonly SkillSaveMessageRow[],
): Map<string, SkillSaveCardView> {
  const entries: { id: string; index: number; reference: SkillSaveCardReference }[] = [];
  rows.forEach((row, index) => {
    const reference = skillSaveCardReference(row.card);
    if (reference !== null) entries.push({ id: row.id, index, reference });
  });
  // The newest pending Card under each name. An older pending Card with the
  // same name has been superseded by this draft.
  const latestPendingByName = new Map<string, { index: number; draft: string }>();
  for (const entry of entries) {
    if (entry.reference.state !== "pending") continue;
    const known = latestPendingByName.get(entry.reference.name);
    if (known === undefined || entry.index > known.index) {
      latestPendingByName.set(entry.reference.name, {
        index: entry.index,
        draft: entry.reference.draft,
      });
    }
  }
  const byDraft = new Map<string, typeof entries>();
  for (const entry of entries) {
    const group = byDraft.get(entry.reference.draft);
    if (group === undefined) byDraft.set(entry.reference.draft, [entry]);
    else group.push(entry);
  }

  const views = new Map<string, SkillSaveCardView>();
  for (const group of byDraft.values()) {
    // A pending Card is the one the reader acted on, so it is the Card that
    // stays in the stream for the draft. A draft with no pending Card (a quiet
    // saved row) keeps its first Card in place for the same reason.
    const anchor = group.find((entry) => entry.reference.state === "pending") ?? group[0];
    if (anchor === undefined) continue;
    const latest = group[group.length - 1] ?? anchor;
    let state = latest.reference.state;
    let reference = latest.reference;
    if (!TERMINAL_STATES.has(state)) {
      const newer = latestPendingByName.get(anchor.reference.name);
      if (
        newer !== undefined &&
        newer.index > latest.index &&
        newer.draft !== anchor.reference.draft
      ) {
        state = "replaced";
      }
      reference = anchor.reference;
    }
    views.set(anchor.id, { reference, state, hidden: false });
    for (const entry of group) {
      if (entry.id === anchor.id) continue;
      views.set(entry.id, {
        reference: entry.reference,
        state: entry.reference.state,
        hidden: true,
      });
    }
  }
  return views;
}

// The heading of a pending confirmation: a new Skill or an update to the one
// the Bot already has.
export function skillSaveCardHeading(reference: Pick<SkillSaveCardReference, "updated">): string {
  return reference.updated
    ? t("chat.skillSave.heading.update")
    : t("chat.skillSave.heading.remember");
}

// The quiet line a saved Card leaves, naming what was remembered or updated.
export function skillSaveSavedLine(
  reference: Pick<SkillSaveCardReference, "title" | "updated">,
): string {
  return reference.updated
    ? t("chat.skillSave.savedUpdated", { title: reference.title })
    : t("chat.skillSave.saved", { title: reference.title });
}

// A terminal Card's one quiet line: undone, cancelled, or replaced, naming
// the flow when its title is known. A saved Card has its own line; pending
// has its confirmation.
export function skillSaveTerminalLine(state: SkillSaveCardState, title?: string): string | null {
  const cleanTitle = title?.trim() ?? "";
  switch (state) {
    case "undone":
      return cleanTitle === ""
        ? t("chat.skillSave.undone")
        : t("chat.skillSave.undoneWithTitle", { title: cleanTitle });
    case "dismissed":
      return cleanTitle === ""
        ? t("chat.skillSave.dismissed")
        : t("chat.skillSave.dismissedWithTitle", { title: cleanTitle });
    case "replaced":
      return cleanTitle === ""
        ? t("chat.skillSave.replaced")
        : t("chat.skillSave.replacedWithTitle", { title: cleanTitle });
    default:
      return null;
  }
}

export function skillSaveScriptNames(scriptNames: readonly string[]): string {
  return scriptNames.join(locale() === "zh-CN" ? "、" : ", ");
}

// The one-line reminder that a Skill carries scripts, which still ask the
// reader before their first run on a computer. Null when the Skill has none.
export function skillSaveScriptsLine(
  reference: Pick<SkillSaveCardReference, "script_names">,
): string | null {
  const count = reference.script_names.length;
  if (count === 0) return null;
  const names = skillSaveScriptNames(reference.script_names);
  return count === 1
    ? t("chat.skillSave.scripts.one", { names })
    : t("chat.skillSave.scripts.many", { count, names });
}

// The calm note that the task read outside content, so the reader checks the
// steps before keeping the Skill.
export function skillSaveExternalHint(
  reference: Pick<SkillSaveCardReference, "reasons">,
): string | null {
  return reference.reasons.includes("external_content") ? t("chat.skillSave.external") : null;
}

// The Space's refusal code, read structurally so every transport's error shape
// works. A conflict means the draft is no longer pending: the page refreshes
// the record so the Card shows the state the Space already holds.
export function skillSaveErrorCode(reason: unknown): string | null {
  if (reason === null || typeof reason !== "object" || !("code" in reason)) return null;
  const code = (reason as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

function unreadable(what: string): Error {
  return new Error(`the ${what} answer was not readable`);
}

// Scripts as either a draft view or a bounded Skill detail names them. A
// bounded detail may omit a script's text, which the caller reads alone.
function readScripts(value: unknown): { name: string; content?: string }[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return null;
  const scripts: { name: string; content?: string }[] = [];
  for (const entry of value) {
    if (!isRecord(entry) || typeof entry.name !== "string" || !validScriptName(entry.name)) {
      return null;
    }
    if (entry.content !== undefined && typeof entry.content !== "string") return null;
    scripts.push(
      typeof entry.content === "string"
        ? { name: entry.name, content: entry.content }
        : { name: entry.name },
    );
  }
  return scripts;
}

// The full draft behind a pending confirmation or a saved Card that has not
// yet named its Skill. Its body and scripts are what `View full content` shows.
export async function skillDraftShow(
  commands: Commands,
  draft: string,
): Promise<SkillSaveContent & { description: string }> {
  const answer = await commands.command("skill_draft_show", { draft });
  if (answer.draft !== draft) throw unreadable("draft");
  return {
    description: answer.description,
    body: answer.body,
    scripts: answer.scripts.map((script) => ({ name: script.name, content: script.content })),
  };
}

// One saved Skill's full content, in the shape the Card's expanded view uses.
// A bounded detail that omits script bodies reads each script alone so the
// reader still sees every script's source.
export async function skillDetailShow(
  commands: Commands,
  skill: string,
): Promise<SkillSaveContent> {
  const answer = await commands.command("skill_detail", { skill });
  if (answer.skill !== skill) throw unreadable("Skill");
  const scripts = readScripts(answer.scripts);
  if (scripts === null) throw unreadable("Skill");
  const missing = scripts.filter((script) => script.content === undefined);
  await Promise.all(
    missing.map(async (script) => {
      const one = await commands.command("skill_detail", { skill, script: script.name });
      let content: string | null = null;
      for (const entry of one.scripts) {
        if (entry.name === script.name && typeof entry.content === "string") {
          content = entry.content;
          break;
        }
      }
      if (content === null) throw unreadable("Skill script");
      script.content = content;
    }),
  );
  return {
    description: answer.description,
    body: answer.body,
    scripts: scripts as { name: string; content: string }[],
  };
}

// Confirms and saves a pending draft, with the reader's edited name and
// description. The Space re-runs validation and the secret scan.
export async function confirmSkillDraft(
  commands: Commands,
  input: SkillDraftConfirmInput,
): Promise<SkillDraftConfirmResult> {
  return commands.command("skill_draft_confirm", {
    draft: input.draft,
    title: input.title,
    description: input.description,
  });
}

// Cancels a pending draft. A draft the Space no longer holds as pending
// answers with a conflict, never success.
export async function dismissSkillDraft(commands: Commands, draft: string): Promise<void> {
  const answer = await commands.command("skill_draft_dismiss", { draft });
  if (!answer.dismissed) throw unreadable("cancellation");
}

// Undoes one saved card from the snapshot it carries: a new Skill is removed
// and an updated one goes back to its previous version.
export async function undoSkillSave(commands: Commands, snapshot: string): Promise<void> {
  await commands.command("skill_save_undo", { snapshot });
}
