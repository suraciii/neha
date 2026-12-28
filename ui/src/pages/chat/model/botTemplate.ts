// The Bot template contract as the client reads it: the `.neha-bot` file, the
// `bot_template` Card payload, and the three template commands. The Space owns
// validation and secret scanning; the client parses strictly enough to render a
// Card or a review drawer and never mistakes malformed input for a template.
// The wire shapes come from the generated `src/generated` types; the parsing
// and HTTP helpers below are the client's own.

import {
  ApiError,
  type BotPicture,
  type BotTemplate,
  type BotTemplateCardMode,
  type BotTemplateCardReference,
  type BotTemplateExport,
  type BotTemplateExportResult,
  type BotTemplateImport,
  type BotTemplateImportResult,
  type BotTemplatePlugin,
  type BotTemplatePluginState,
  type BotTemplatePluginStatus,
  type BotTemplatePreview,
  type BotTemplatePreviewResult,
  type BotTemplatePublish,
  type BotTemplatePublishResult,
  type BotTemplateReference,
  type BotTemplateRevoke,
  type BotTemplateRevokeResult,
  type BotTemplateSkill,
  type BotTemplateSkillScript,
  type BotTemplateStatus,
  type BotTemplateStatusResult,
  type BotTemplateSummary,
  type Card,
  type Commands,
  type TemplateSecretHit,
  type TemplateSecretRule,
  type TemplateSecretSeverity,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { invalidArgumentReason, messageFor } from "@/shared/lib/errors";

export type {
  BotTemplate,
  BotTemplateCardMode,
  BotTemplateCardReference,
  BotTemplateExport,
  BotTemplateExportResult,
  BotTemplateImport,
  BotTemplateImportResult,
  BotTemplatePlugin,
  BotTemplatePluginState,
  BotTemplatePluginStatus,
  BotTemplatePreview,
  BotTemplatePreviewResult,
  BotTemplatePublish,
  BotTemplatePublishResult,
  BotTemplateReference,
  BotTemplateRevoke,
  BotTemplateRevokeResult,
  BotTemplateSkill,
  BotTemplateSkillScript,
  BotTemplateStatus,
  BotTemplateStatusResult,
  BotTemplateSummary,
  TemplateSecretHit,
  TemplateSecretRule,
  TemplateSecretSeverity,
};

// The import arguments the drawer and the New Bot form build. Kept local so a
// generated payload that marks `plugins` required or nullable never changes the
// UI call sites; the helper always sends the explicit selection. Exactly one of
// `file` or `url` names the template: the forms import the digest a preview
// stored, while the API also accepts a public template link.
export interface BotTemplateImportArgs {
  file?: string;
  url?: string;
  name?: string;
  computer?: string;
  plugins?: string[];
}

// The kind of Card that shows a Bot template draft or import prompt.
export const BOT_TEMPLATE_CARD_KIND = "bot_template";

export const BOT_TEMPLATE_FORMAT = "neha-bot-template";
export const BOT_TEMPLATE_VERSION = 1;
export const BOT_TEMPLATE_MEDIA_TYPE = "application/vnd.neha.bot-template+json";
export const BOT_TEMPLATE_FILE_SUFFIX = ".neha-bot";
export const BOT_TEMPLATE_FILES_PATH = "/api/bot-template/files";

export const MAX_BOT_TEMPLATE_BYTES = 2 * 1024 * 1024;
export const MAX_TEMPLATE_NAME_CHARS = 120;
export const MAX_TEMPLATE_DESCRIPTION_CHARS = 280;
export const MAX_TEMPLATE_INSTRUCTIONS_BYTES = 4 * 1024;
export const MAX_TEMPLATE_GUIDELINES = 50;
export const MAX_TEMPLATE_GUIDELINES_CHARS = 4_000;
export const MAX_TEMPLATE_STARTER_PROMPTS = 3;
export const MAX_TEMPLATE_STARTER_PROMPT_CHARS = 160;
export const MAX_TEMPLATE_SKILLS = 16;
export const MAX_TEMPLATE_SKILL_REFERENCES = 16;
export const MAX_TEMPLATE_SKILL_SCRIPTS = 16;
export const MAX_TEMPLATE_PLUGINS = 16;
export const MAX_TEMPLATE_SETUP_NOTES = 8;
export const MAX_TEMPLATE_SETUP_NOTE_CHARS = 200;

const CARD_REFERENCE_KEYS = new Set([
  "mode",
  "summary",
  "file",
  "size",
  "excluded_notes",
  "excluded_plugins",
]);
const SUMMARY_KEYS = new Set([
  "name",
  "description",
  "picture",
  "guidelines",
  "starter_prompts",
  "skills",
  "skill_scripts",
  "plugins",
  "setup_notes",
  "soft_warnings",
]);
const TEMPLATE_KEYS = new Set([
  "format",
  "version",
  "name",
  "description",
  "picture",
  "instructions",
  "guidelines",
  "starter_prompts",
  "skills",
  "recommended_plugins",
  "setup_notes",
]);
const SKILL_KEYS = new Set(["name", "description", "body", "references", "scripts"]);
const FILE_KEYS = new Set(["name", "content"]);
const PLUGIN_KEYS = new Set(["plugin_id", "name", "reason"]);
const HEX_DIGEST = /^[0-9a-f]{64}$/;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasOnlyKeys(value: Record<string, unknown>, allowed: ReadonlySet<string>): boolean {
  return Object.keys(value).every((key) => allowed.has(key));
}

function charCount(value: string): number {
  return Array.from(value).length;
}

function count(value: unknown, max: number, fallback?: number): number | undefined {
  if (value === undefined && fallback !== undefined) return fallback;
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0 || value > max) {
    return undefined;
  }
  return value;
}

function readSummary(value: unknown): BotTemplateSummary | null {
  if (!isRecord(value) || !hasOnlyKeys(value, SUMMARY_KEYS)) return null;
  const { name, description, picture } = value;
  if (typeof name !== "string" || name.trim() === "") return null;
  if (charCount(name.trim()) > MAX_TEMPLATE_NAME_CHARS) return null;
  if (typeof description !== "string" || charCount(description) > MAX_TEMPLATE_DESCRIPTION_CHARS) {
    return null;
  }
  let readPicture: BotPicture | undefined;
  if (picture !== undefined) {
    if (!isRecord(picture)) return null;
    readPicture = picture as unknown as BotPicture;
  }
  const guidelines = count(value.guidelines, MAX_TEMPLATE_GUIDELINES);
  const starter_prompts = count(value.starter_prompts, MAX_TEMPLATE_STARTER_PROMPTS);
  const skills = count(value.skills, MAX_TEMPLATE_SKILLS);
  const skill_scripts = count(
    value.skill_scripts,
    MAX_TEMPLATE_SKILLS * MAX_TEMPLATE_SKILL_SCRIPTS,
  );
  const plugins = count(value.plugins, MAX_TEMPLATE_PLUGINS);
  const setup_notes = count(value.setup_notes, MAX_TEMPLATE_SETUP_NOTES);
  const soft_warnings = count(value.soft_warnings, Number.MAX_SAFE_INTEGER);
  if (
    guidelines === undefined ||
    starter_prompts === undefined ||
    skills === undefined ||
    skill_scripts === undefined ||
    plugins === undefined ||
    setup_notes === undefined ||
    soft_warnings === undefined
  ) {
    return null;
  }
  return {
    name,
    description,
    ...(readPicture === undefined ? {} : { picture: readPicture }),
    guidelines,
    starter_prompts,
    skills,
    skill_scripts,
    plugins,
    setup_notes,
    soft_warnings,
  };
}

// The template a `bot_template` Card names, or null when the Card's input is
// not a well-formed reference. The Card carries only this summary and a file
// digest, never template contents or secrets.
export function botTemplateCardReference(
  card: Card | null | undefined,
): BotTemplateCardReference | null {
  if (card === null || card === undefined || card.kind !== BOT_TEMPLATE_CARD_KIND) return null;
  if (
    card.file != null ||
    card.result != null ||
    card.csp != null ||
    card.server != null ||
    card.question != null ||
    (card.permissions != null && card.permissions.length > 0)
  ) {
    return null;
  }
  const input = card.input;
  if (!isRecord(input) || !hasOnlyKeys(input, CARD_REFERENCE_KEYS)) return null;
  const mode = input.mode;
  if (mode !== "draft" && mode !== "import") return null;
  const summary = readSummary(input.summary);
  if (summary === null) return null;
  const file = input.file;
  if (typeof file !== "string" || !HEX_DIGEST.test(file)) return null;
  const size = count(input.size, MAX_BOT_TEMPLATE_BYTES);
  if (size === undefined) return null;
  const excluded_notes = count(input.excluded_notes, Number.MAX_SAFE_INTEGER, 0);
  const excluded_plugins = count(input.excluded_plugins, Number.MAX_SAFE_INTEGER, 0);
  if (excluded_notes === undefined || excluded_plugins === undefined) return null;
  return {
    mode,
    summary,
    file,
    size,
    excluded_notes,
    excluded_plugins,
  };
}

function readSkillFileList(
  value: unknown,
  max: number,
): { name: string; content: string }[] | null | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length > max) return null;
  const files: { name: string; content: string }[] = [];
  for (const entry of value) {
    if (!isRecord(entry) || !hasOnlyKeys(entry, FILE_KEYS)) return null;
    if (typeof entry.name !== "string" || typeof entry.content !== "string") return null;
    files.push({ name: entry.name, content: entry.content });
  }
  return files;
}

function readSkill(value: unknown): BotTemplateSkill | null {
  if (!isRecord(value) || !hasOnlyKeys(value, SKILL_KEYS)) return null;
  const { name, description, body } = value;
  if (typeof name !== "string" || typeof description !== "string" || typeof body !== "string") {
    return null;
  }
  const references = readSkillFileList(value.references, MAX_TEMPLATE_SKILL_REFERENCES);
  const scripts = readSkillFileList(value.scripts, MAX_TEMPLATE_SKILL_SCRIPTS);
  if (references === null || scripts === null) return null;
  return {
    name,
    description,
    body,
    ...(references === undefined || references.length === 0 ? {} : { references }),
    ...(scripts === undefined || scripts.length === 0 ? {} : { scripts }),
  };
}

function readPlugin(value: unknown): BotTemplatePlugin | null {
  if (!isRecord(value) || !hasOnlyKeys(value, PLUGIN_KEYS)) return null;
  const { plugin_id, name, reason } = value;
  if (typeof plugin_id !== "string" || typeof name !== "string" || typeof reason !== "string") {
    return null;
  }
  return { plugin_id, name, reason };
}

function readStringList(value: unknown, max: number): string[] | null | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length > max) return null;
  const items: string[] = [];
  for (const entry of value) {
    if (typeof entry !== "string") return null;
    items.push(entry);
  }
  return items;
}

// A `.neha-bot` object, read directly from a file the User chose. Optional
// fields that are present carry the value the file spelled; an explicit null
// is refused the way the Space refuses it.
export function parseBotTemplateValue(value: unknown): BotTemplate | null {
  if (!isRecord(value) || !hasOnlyKeys(value, TEMPLATE_KEYS)) return null;
  if (value.format !== BOT_TEMPLATE_FORMAT || value.version !== BOT_TEMPLATE_VERSION) return null;
  const { name, description } = value;
  if (typeof name !== "string" || name.trim() === "") return null;
  if (charCount(name.trim()) > MAX_TEMPLATE_NAME_CHARS) return null;
  if (typeof description !== "string" || charCount(description) > MAX_TEMPLATE_DESCRIPTION_CHARS) {
    return null;
  }
  let picture: BotPicture | undefined;
  if (value.picture !== undefined) {
    if (!isRecord(value.picture)) return null;
    picture = value.picture as unknown as BotPicture;
  }
  let instructions: string | undefined;
  if (value.instructions !== undefined) {
    if (typeof value.instructions !== "string") return null;
    if (new TextEncoder().encode(value.instructions).byteLength > MAX_TEMPLATE_INSTRUCTIONS_BYTES) {
      return null;
    }
    instructions = value.instructions;
  }
  const guidelines = readStringList(value.guidelines, MAX_TEMPLATE_GUIDELINES);
  if (
    guidelines === null ||
    (guidelines !== undefined &&
      guidelines.reduce((total, line) => total + charCount(line), 0) >
        MAX_TEMPLATE_GUIDELINES_CHARS)
  ) {
    return null;
  }
  const starter_prompts = readStringList(value.starter_prompts, MAX_TEMPLATE_STARTER_PROMPTS);
  if (
    starter_prompts === null ||
    (starter_prompts !== undefined &&
      starter_prompts.some((prompt) => charCount(prompt) > MAX_TEMPLATE_STARTER_PROMPT_CHARS))
  ) {
    return null;
  }
  let skills: BotTemplateSkill[] | undefined;
  if (value.skills !== undefined) {
    if (!Array.isArray(value.skills) || value.skills.length > MAX_TEMPLATE_SKILLS) return null;
    const read: BotTemplateSkill[] = [];
    for (const entry of value.skills) {
      const skill = readSkill(entry);
      if (skill === null) return null;
      read.push(skill);
    }
    skills = read;
  }
  let recommended_plugins: BotTemplatePlugin[] | undefined;
  if (value.recommended_plugins !== undefined) {
    if (
      !Array.isArray(value.recommended_plugins) ||
      value.recommended_plugins.length > MAX_TEMPLATE_PLUGINS
    ) {
      return null;
    }
    const read: BotTemplatePlugin[] = [];
    for (const entry of value.recommended_plugins) {
      const plugin = readPlugin(entry);
      if (plugin === null) return null;
      read.push(plugin);
    }
    recommended_plugins = read;
  }
  const setup_notes = readStringList(value.setup_notes, MAX_TEMPLATE_SETUP_NOTES);
  if (
    setup_notes === null ||
    (setup_notes !== undefined &&
      setup_notes.some((note) => charCount(note) > MAX_TEMPLATE_SETUP_NOTE_CHARS))
  ) {
    return null;
  }
  return {
    format: BOT_TEMPLATE_FORMAT,
    version: BOT_TEMPLATE_VERSION,
    name,
    description,
    ...(picture === undefined ? {} : { picture }),
    ...(instructions === undefined ? {} : { instructions }),
    ...(guidelines === undefined ? {} : { guidelines }),
    ...(starter_prompts === undefined ? {} : { starter_prompts }),
    ...(skills === undefined ? {} : { skills }),
    ...(recommended_plugins === undefined ? {} : { recommended_plugins }),
    ...(setup_notes === undefined ? {} : { setup_notes }),
  };
}

export function parseBotTemplateBytes(bytes: Uint8Array): BotTemplate | null {
  if (bytes.byteLength === 0 || bytes.byteLength > MAX_BOT_TEMPLATE_BYTES) return null;
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
  try {
    return parseBotTemplateValue(JSON.parse(text) as unknown);
  } catch {
    return null;
  }
}

// The canonical-ish JSON bytes the Editor uploads for the Space to validate,
// scan, and store. The Space re-serializes its own canonical file on export, so
// these bytes only need to carry the template the User reviewed.
export function serializeBotTemplate(template: BotTemplate): Uint8Array {
  return new TextEncoder().encode(JSON.stringify(template));
}

export interface BotTemplateEdits {
  name: string;
  description: string;
  excludedGuidelines: ReadonlySet<number>;
  excludedSkills: ReadonlySet<number>;
  excludedPlugins: ReadonlySet<string>;
}

// The template the review drawer would download: renamed and with every item
// the User unchecked left out. Absent optional fields stay absent.
export function buildEditedBotTemplate(
  template: BotTemplate,
  edits: BotTemplateEdits,
): BotTemplate {
  const guidelines = (template.guidelines ?? []).filter(
    (_, index) => !edits.excludedGuidelines.has(index),
  );
  const skills = (template.skills ?? []).filter((_, index) => !edits.excludedSkills.has(index));
  const recommended_plugins = (template.recommended_plugins ?? []).filter(
    (plugin) => !edits.excludedPlugins.has(plugin.plugin_id),
  );
  const instructions = template.instructions;
  return {
    format: BOT_TEMPLATE_FORMAT,
    version: BOT_TEMPLATE_VERSION,
    name: edits.name.trim(),
    description: edits.description.trim(),
    ...(template.picture === undefined ? {} : { picture: template.picture }),
    ...(instructions === undefined || instructions === "" ? {} : { instructions }),
    ...(guidelines.length === 0 ? {} : { guidelines }),
    ...((template.starter_prompts ?? []).length === 0
      ? {}
      : { starter_prompts: template.starter_prompts }),
    ...(skills.length === 0 ? {} : { skills }),
    ...(recommended_plugins.length === 0 ? {} : { recommended_plugins }),
    ...((template.setup_notes ?? []).length === 0 ? {} : { setup_notes: template.setup_notes }),
  };
}

export function countTemplateScripts(template: BotTemplate): number {
  return (template.skills ?? []).reduce((total, skill) => total + (skill.scripts?.length ?? 0), 0);
}

// The Card and both reviews count the same contents. In the owner's review
// these numbers describe the edited copy, not the original draft.
export function templateContents(
  {
    guidelines,
    skills,
    starter_prompts: starters,
  }: Pick<BotTemplateSummary, "guidelines" | "skills" | "starter_prompts">,
  includeInstructions = false,
): string {
  const parts = includeInstructions ? [t("bot.template.card.instructions")] : [];
  if (guidelines > 0)
    parts.push(
      guidelines === 1
        ? t("bot.template.card.guidelines.one")
        : t("bot.template.card.guidelines.many", { count: guidelines }),
    );
  if (skills > 0)
    parts.push(
      skills === 1
        ? t("bot.template.card.skills.one")
        : t("bot.template.card.skills.many", { count: skills }),
    );
  if (starters > 0)
    parts.push(
      starters === 1
        ? t("bot.template.card.starters.one")
        : t("bot.template.card.starters.many", { count: starters }),
    );
  return parts.length > 0 ? parts.join(" · ") : t("bot.template.card.instructions");
}

// Both import paths start with only the receiver's installed, enabled plugins.
// The wire selection is always explicit, including an empty list.
export function installedTemplatePlugins(preview: BotTemplatePreviewResult): ReadonlySet<string> {
  return new Set(preview.plugins.filter((p) => p.state === "installed").map((p) => p.plugin_id));
}

export function pluginSelectable(plugin: BotTemplatePluginStatus): boolean {
  return plugin.state === "installed" || (plugin.state === "available" && plugin.can_install);
}

export function selectedTemplatePluginIds(
  preview: BotTemplatePreviewResult,
  selected: ReadonlySet<string>,
): string[] {
  return preview.plugins
    .filter((plugin) => selected.has(plugin.plugin_id) && pluginSelectable(plugin))
    .map((plugin) => plugin.plugin_id);
}

// Recommended plugins the receiver could not enable during import (disabled in
// the Space, unavailable to non-Admins, or skipped by the Space on import).
export function unavailableTemplatePluginNames(
  preview: BotTemplatePreviewResult,
  skippedIds: readonly string[] = [],
): string[] {
  const names: string[] = [];
  const seen = new Set<string>();
  const add = (label: string) => {
    const trimmed = label.trim();
    if (trimmed === "" || seen.has(trimmed)) return;
    seen.add(trimmed);
    names.push(trimmed);
  };
  for (const plugin of preview.plugins) {
    if (!pluginSelectable(plugin) || skippedIds.includes(plugin.plugin_id)) {
      add(plugin.name || plugin.plugin_id);
    }
  }
  for (const id of skippedIds) {
    if (!preview.plugins.some((plugin) => plugin.plugin_id === id)) add(id);
  }
  return names;
}

// The Message whose draft template Card is the active one in a Chat: the
// newest draft Card is active and every earlier draft Card reads as Replaced.
// Import Cards never take part in that rule.
export function latestDraftTemplateMessageId(
  rows: readonly { id: string; card?: Card | null }[],
): string | null {
  let latest: string | null = null;
  for (const row of rows) {
    if (botTemplateCardReference(row.card)?.mode === "draft") latest = row.id;
  }
  return latest;
}

// Where a Bot's public template link stands, as the owner's status answer
// tells it. `unknown` means no status was read (a Local or non-serving Space,
// another reader, or a failed read), so the Card keeps its offline download.
export type BotTemplateLinkKind = "active" | "revoked" | "none" | "unknown";

export function templateLinkKind(
  status: BotTemplateStatusResult | null | undefined,
): BotTemplateLinkKind {
  if (status === null || status === undefined) return "unknown";
  // A revoked link keeps its timestamps but never a URL: it is a tombstone
  // until the owner publishes again.
  if (status.revoked_at != null) return "revoked";
  if (status.url != null) return "active";
  return "none";
}

export function templateLinkIsActive(status: BotTemplateStatusResult | null | undefined): boolean {
  return templateLinkKind(status) === "active";
}

export function templateLinkIsRevoked(status: BotTemplateStatusResult | null | undefined): boolean {
  return templateLinkKind(status) === "revoked";
}

// The Card's visible state. `published` and `revoked` join the PR1 draft,
// replaced, and import states; a draft that has an active link with a
// different snapshot stays a draft whose main action updates the link.
export type BotTemplateCardStatus = "draft" | "replaced" | "import" | "published" | "revoked";

// What a draft Card's main action does. A download is the offline PR1 action;
// publish and update both open the review drawer, where the publish happens.
export type BotTemplateCardAction = "download" | "publish" | "update";

export interface BotTemplateCardState {
  status: BotTemplateCardStatus;
  action: BotTemplateCardAction;
}

function draftIsPostRevoke(
  messageAt: string | null | undefined,
  link: BotTemplateStatusResult | null | undefined,
): boolean {
  if (!messageAt || !link?.revoked_at) return false;
  const messageMs = Date.parse(messageAt);
  const revokedMs = Date.parse(link.revoked_at);
  return Number.isFinite(messageMs) && Number.isFinite(revokedMs) && messageMs > revokedMs;
}

export function deriveBotTemplateCardState(input: {
  reference: BotTemplateCardReference;
  latest: boolean;
  publicPagesEnabled: boolean;
  owned: boolean;
  link?: BotTemplateStatusResult | null;
  messageAt?: string | null;
}): BotTemplateCardState {
  if (input.reference.mode === "import") return { status: "import", action: "download" };
  // Only the newest draft in the Chat is actionable; every earlier draft is
  // replaced whatever the Bot's link says.
  if (!input.latest) return { status: "replaced", action: "download" };
  // Without a link status the owner reads the Card as PR1 did: offline
  // download. This covers a Local or non-serving Space, another reader, and a
  // status read that has not landed or failed.
  if (!input.publicPagesEnabled || !input.owned || input.link == null) {
    return { status: "draft", action: "download" };
  }
  const kind = templateLinkKind(input.link);
  if (kind === "active") {
    return input.link.snapshot === input.reference.file
      ? { status: "published", action: "download" }
      : { status: "draft", action: "update" };
  }
  if (kind === "revoked") {
    return draftIsPostRevoke(input.messageAt, input.link)
      ? { status: "draft", action: "publish" }
      : { status: "revoked", action: "download" };
  }
  return { status: "draft", action: "publish" };
}

// Whether the Chat's newest draft Card is already the live public snapshot.
// Such a draft does not block a fresh Share as template request: the owner is
// updating the same link with a new draft, while an unpublished or out-of-date
// draft keeps PR1's protection against overwriting work.
export function latestDraftTemplateIsPublished(input: {
  messages: readonly { id: string; card?: Card | null }[];
  publicPagesEnabled: boolean;
  link?: BotTemplateStatusResult | null;
}): boolean {
  if (!input.publicPagesEnabled || input.link == null) return false;
  const latest = latestDraftTemplateMessageId(input.messages);
  if (latest === null) return false;
  const message = input.messages.find((row) => row.id === latest);
  const reference = botTemplateCardReference(message?.card);
  if (reference === null) return false;
  return templateLinkKind(input.link) === "active" && input.link.snapshot === reference.file;
}

// Whether the Chat's newest draft Card predates a revoked public link and is
// therefore settled rather than an in-progress post-revoke draft. Such a Card
// lets "Prepare new copy" send a fresh curation prompt cleanly.
export function latestDraftTemplateIsRevoked(input: {
  messages: readonly { id: string; at?: string | null; card?: Card | null }[];
  publicPagesEnabled: boolean;
  link?: BotTemplateStatusResult | null;
}): boolean {
  if (!input.publicPagesEnabled || input.link == null) return false;
  if (templateLinkKind(input.link) !== "revoked") return false;
  const latest = latestDraftTemplateMessageId(input.messages);
  if (latest === null) return false;
  const message = input.messages.find((row) => row.id === latest);
  if (!message) return false;
  return !draftIsPostRevoke(message.at, input.link);
}

// Whether a request to prepare a copy may send the curation prompt on its own:
// the composer is empty, no Run is working, and no draft template Card already
// waits for review in the Chat.
export function canShareTemplateNow(state: {
  draft: string;
  busy: boolean;
  hasDraftCard: boolean;
}): boolean {
  return state.draft === "" && !state.busy && !state.hasDraftCard;
}

// The scan's two severities: a hard block stops sharing, while soft warnings
// can be confirmed after review.
export function hardTemplateWarnings(warnings: readonly TemplateSecretHit[]): TemplateSecretHit[] {
  return warnings.filter((hit) => hit.severity !== "soft_warning");
}

export function softTemplateWarnings(warnings: readonly TemplateSecretHit[]): TemplateSecretHit[] {
  return warnings.filter((hit) => hit.severity === "soft_warning");
}

export function templateErrorText(reason: unknown): string {
  return invalidArgumentReason(reason) ?? messageFor(reason);
}

// How a URL-mode preview failure should read: a link that is gone has its own
// sentence; a template the Space refused for its own contents keeps the
// Space's sanitized sentence; every other fetch failure tells the reader to
// download the file and upload it instead. File mode keeps the PR1 mapping.
export type BotTemplateUrlError =
  { kind: "unavailable" } | { kind: "invalid"; message: string } | { kind: "unreachable" };

const TEMPLATE_URL_INVALID_PREFIXES = [
  "the template carries credentials at ",
  "the template is not valid: ",
] as const;

export function botTemplateUrlError(reason: unknown): BotTemplateUrlError {
  const code =
    reason !== null && typeof reason === "object" && "code" in reason
      ? (reason as { code?: unknown }).code
      : null;
  if (code === "not_found") return { kind: "unavailable" };
  if (code === "invalid_argument") {
    const message = invalidArgumentReason(reason);
    if (
      message !== null &&
      TEMPLATE_URL_INVALID_PREFIXES.some((prefix) => message.startsWith(prefix))
    ) {
      return { kind: "invalid", message };
    }
  }
  return { kind: "unreachable" };
}

export function botTemplateExport(
  commands: Commands,
  args: { bot: string; file?: string; raw?: boolean },
): Promise<BotTemplateExportResult> {
  const payload: BotTemplateExport = {
    bot: args.bot,
    raw: args.raw === true,
    ...(args.file === undefined ? {} : { file: args.file }),
  };
  return commands.command("bot_template_export", payload);
}

// The preview source is explicit: a stored digest or a public link. The older
// string form still names a stored file, so existing callers keep working.
export type BotTemplatePreviewSource = { file: string } | { url: string };

export function previewBotTemplate(
  commands: Commands,
  source: string | BotTemplatePreviewSource,
): Promise<BotTemplatePreviewResult> {
  const payload: BotTemplatePreview =
    typeof source === "string"
      ? { file: source }
      : "file" in source
        ? { file: source.file }
        : { url: source.url };
  return commands.command("bot_template_preview", payload);
}

export function botTemplateImport(
  commands: Commands,
  args: BotTemplateImportArgs,
): Promise<BotTemplateImportResult> {
  // The selection is always explicit: `[]` means the user unchecked every
  // recommended plugin, which the Space distinguishes from an absent list
  // (none sent means enable the installed recommended plugins by default).
  const payload: BotTemplateImport = {
    ...(args.file === undefined || args.file === "" ? {} : { file: args.file }),
    ...(args.url === undefined || args.url === "" ? {} : { url: args.url }),
    ...(args.name === undefined || args.name === "" ? {} : { name: args.name }),
    ...(args.computer === undefined || args.computer === "" ? {} : { computer: args.computer }),
    plugins: args.plugins ?? [],
  };
  return commands.command("bot_template_import", payload);
}

// Publishes one stored canonical template as the Bot's public snapshot. The
// answer carries only the Bot: the owner reads the link through status, so a
// token never travels in a command result. An active link keeps its address
// and updates its snapshot in place.
export function botTemplatePublish(
  commands: Commands,
  args: { bot: string; file: string },
): Promise<BotTemplatePublishResult> {
  const payload: BotTemplatePublish = { bot: args.bot, file: args.file };
  return commands.command("bot_template_publish", payload);
}

// Reads the owner's view of one Bot's public template link. Every field but
// the Bot is absent when it never published; a revoked link keeps its
// timestamps without a URL or snapshot.
export function botTemplateStatus(
  commands: Commands,
  args: { bot: string },
): Promise<BotTemplateStatusResult> {
  const payload: BotTemplateStatus = { bot: args.bot };
  return commands.command("bot_template_status", payload);
}

// Revokes one Bot's public template link. A link that is already gone or
// revoked answers `revoked: false` without changing anything.
export function botTemplateRevoke(
  commands: Commands,
  args: { bot: string },
): Promise<BotTemplateRevokeResult> {
  const payload: BotTemplateRevoke = { bot: args.bot };
  return commands.command("bot_template_revoke", payload);
}

export interface UploadedBotTemplate {
  file: string;
  size: number;
}

// Uploads `.neha-bot` bytes over the same-origin HTTP route: the bytes stay
// out of the command frame, and the Space answers the digest the commands name.
export async function uploadBotTemplateBytes(bytes: Uint8Array): Promise<UploadedBotTemplate> {
  const response = await fetch(BOT_TEMPLATE_FILES_PATH, {
    method: "POST",
    credentials: "same-origin",
    headers: {
      "content-type": BOT_TEMPLATE_MEDIA_TYPE,
      origin: window.location.origin,
    },
    body: new Uint8Array(bytes),
  });
  if (!response.ok) throw await httpError(response);
  const answer = (await response.json()) as unknown;
  if (
    !isRecord(answer) ||
    typeof answer.file !== "string" ||
    !HEX_DIGEST.test(answer.file) ||
    typeof answer.size !== "number"
  ) {
    throw new ApiError(response.status, "invalid_response", "The upload answer was not readable.");
  }
  return { file: answer.file, size: answer.size };
}

export async function downloadBotTemplateBytes(file: string): Promise<Uint8Array> {
  const response = await fetch(`${BOT_TEMPLATE_FILES_PATH}/${encodeURIComponent(file)}`, {
    credentials: "same-origin",
  });
  if (!response.ok) throw await httpError(response);
  return new Uint8Array(await response.arrayBuffer());
}

async function httpError(response: Response): Promise<ApiError> {
  let body: { code?: unknown; message?: unknown } | null = null;
  try {
    const parsed = (await response.json()) as unknown;
    if (isRecord(parsed)) body = parsed;
  } catch {
    // A refusal without a JSON body still carries its status.
  }
  const code = typeof body?.code === "string" ? body.code : "http_error";
  const message =
    typeof body?.message === "string" && body.message.trim() !== ""
      ? body.message
      : `Request failed (${response.status})`;
  return new ApiError(response.status, code, message, body);
}

// Hands the `.neha-bot` bytes to the browser as a named download. The name the
// Space chose is kept; a name without the suffix still downloads as a template.
export function saveBotTemplateFile(fileName: string, bytes: Uint8Array): void {
  if (
    typeof URL === "undefined" ||
    typeof URL.createObjectURL !== "function" ||
    typeof document === "undefined"
  ) {
    return;
  }
  const trimmed = fileName.trim();
  const named = trimmed === "" ? "bot-template" : trimmed;
  const name = named.toLowerCase().endsWith(BOT_TEMPLATE_FILE_SUFFIX)
    ? named
    : `${named}${BOT_TEMPLATE_FILE_SUFFIX}`;
  const blob = new Blob([new Uint8Array(bytes)], { type: BOT_TEMPLATE_MEDIA_TYPE });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
  // Give the browser a turn to start the download before its blob URL goes.
  if (typeof URL.revokeObjectURL === "function") {
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }
}
