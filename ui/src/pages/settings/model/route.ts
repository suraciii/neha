// The Settings route's own authority: the section names a phone history entry
// or ActionTarget may carry, the section a chosen or addressed name resolves to
// in the current posture, and the one-shot request that opens the Computers
// add flow. The shell's route and the Settings dialog read the same rules, so
// these live apart from the Settings page's model and views.
import { createSignal } from "solid-js";
import type { Model, ProviderScope } from "@/shared/api";

// What a Settings address may name. The dialog lists one flat set of rows and
// shows the chosen one beside it; the legacy names below survive so a bookmark,
// phone history entry, or Action card from an older build still lands on the
// page that absorbed it. They are never navigation rows.
export type SettingsSection =
  | "preferences"
  | "approvals"
  | "usage"
  | "models"
  // A legacy phone history entry opened the old Personal Models pane. The
  // workbench now owns both scopes, so this name survives only to select the
  // Personal scope on the way in; it is never a navigation row.
  | "personal-models"
  | "space-usage"
  | "computers"
  | "space-computers"
  | "plugins"
  | "automations"
  | "labs"
  | "space-labs"
  | "vault"
  | "members"
  | "notifications"
  | "channels"
  | "account";

// The folded group a deep link inside Preferences lands on.
export type PreferencesFocusAnchor = "notifications" | "companion" | "concurrency";

export function normalizeSettingsSection(value: unknown): SettingsSection | null {
  return value === "preferences" ||
    value === "approvals" ||
    value === "usage" ||
    value === "models" ||
    value === "personal-models" ||
    value === "space-usage" ||
    value === "computers" ||
    value === "space-computers" ||
    value === "plugins" ||
    value === "automations" ||
    value === "labs" ||
    value === "space-labs" ||
    value === "vault" ||
    value === "members" ||
    value === "notifications" ||
    value === "channels" ||
    value === "account"
    ? value
    : null;
}

// The Settings navigation rows: the everyday destinations lead, and the
// governance and account rows sit under a light separator. A personal Local
// Space hides Members and folds the Space-only names away, so the same two
// groups hold fewer rows there.
export const SETTINGS_NAV_MAIN: readonly SettingsSection[] = [
  "preferences",
  "models",
  "computers",
  "channels",
  "plugins",
  "automations",
  "approvals",
  "vault",
];

export const SETTINGS_NAV_GOVERNANCE: readonly SettingsSection[] = [
  "usage",
  "members",
  "labs",
  "account",
];

// The row an addressed section lands on. A legacy name still selects a real
// page: the Workbench it used to be, or the Preferences group that absorbed it.
// Callers that need the old name for a scope or an in-page anchor read the
// direct address before this mapping.
export function canonicalSettingsSection(section: SettingsSection): SettingsSection {
  switch (section) {
    case "personal-models":
      return "models";
    case "space-computers":
      return "computers";
    case "space-usage":
      return "usage";
    case "notifications":
      return "preferences";
    case "space-labs":
      return "labs";
    default:
      return section;
  }
}

// The sections a personal Local Space folds away: it has no Space-level
// governance pages, so every one of them lands on Preferences. A historical
// Local Space with more Members and every Hosted Deployment keep them.
const SOLO_LOCAL_FOLDED_SECTIONS: ReadonlySet<SettingsSection> = new Set([
  "members",
  "space-usage",
  "space-computers",
]);

// The one section authority shared by the route, the Settings model's reads,
// and the dialog: the section a chosen or addressed name resolves to in the
// current posture. A null choice stays null so a narrow viewport still opens
// the section list; callers that show a pane coalesce it to Preferences.
export function effectiveSettingsSection(
  section: SettingsSection | null,
  soloLocal: boolean,
): SettingsSection | null {
  if (section === null) return null;
  if (soloLocal) return SOLO_LOCAL_FOLDED_SECTIONS.has(section) ? "preferences" : section;
  return section;
}

// A one-shot request from a navigation target to open the Computers section's
// add flow. The counter stays pending until the section consumes it, so the
// request survives the dialog opening and a repeated open never replays it.
const [computerAddRequestSignal, setComputerAddRequest] = createSignal(0);
let computerAddConsumed = 0;

export function requestComputerAdd(): void {
  setComputerAddRequest((count) => count + 1);
}

export function computerAddRequest(): number {
  return computerAddRequestSignal();
}

export function consumeComputerAdd(requested: number): boolean {
  if (requested === computerAddConsumed) return false;
  computerAddConsumed = requested;
  return true;
}

/** Drops a pending add-flow request when the signed-in session leaves. */
export function clearComputerAddRequest(): void {
  setComputerAddRequest(0);
  computerAddConsumed = 0;
}

// A one-shot request from another surface (the Bot panel's Tools page) to open
// one Computer's detail page in Settings → Personal Computers. The request
// stays pending until the Computers section shows it, and names the Computer
// so the dialog opens that page's detail rather than the list or the add flow.
export interface ComputerDetailRequest {
  request: number;
  computer: string;
}

const [computerDetailRequestSignal, setComputerDetailRequestSignal] =
  createSignal<ComputerDetailRequest | null>(null);
let computerDetailRequestCount = 0;
let computerDetailConsumed = 0;

export function requestComputerDetail(computer: string): void {
  computerDetailRequestCount += 1;
  setComputerDetailRequestSignal({ request: computerDetailRequestCount, computer });
}

export function computerDetailRequest(): ComputerDetailRequest | null {
  return computerDetailRequestSignal();
}

export function consumeComputerDetail(requested: number): boolean {
  if (requested === computerDetailConsumed) return false;
  computerDetailConsumed = requested;
  return true;
}

/** Drops a pending Computer-detail request when the signed-in surface leaves. */
export function clearComputerDetailRequest(): void {
  setComputerDetailRequestSignal(null);
  computerDetailRequestCount = 0;
  computerDetailConsumed = 0;
  clearComputerMcpDraftRequest();
}

// A one-shot request from Plugins → Manual add to hand off a pasted local
// command / `mcpServers` JSON snippet (or open the local MCP add form) on a
// specific Personal Computer.
export interface ComputerMcpDraftRequest {
  request: number;
  computer: string;
  snippet?: string;
}

const [computerMcpDraftSignal, setComputerMcpDraftSignal] =
  createSignal<ComputerMcpDraftRequest | null>(null);
let computerMcpDraftCount = 0;
let computerMcpDraftConsumed = 0;

export function requestComputerMcpDraft(computer: string, snippet?: string): void {
  computerMcpDraftCount += 1;
  setComputerMcpDraftSignal({
    request: computerMcpDraftCount,
    computer,
    ...(snippet !== undefined && snippet.trim() !== "" ? { snippet } : {}),
  });
}

export function computerMcpDraftRequest(): ComputerMcpDraftRequest | null {
  const current = computerMcpDraftSignal();
  return current !== null && current.request > computerMcpDraftConsumed ? current : null;
}

export function consumeComputerMcpDraft(requested: number): boolean {
  if (requested <= computerMcpDraftConsumed) return false;
  computerMcpDraftConsumed = requested;
  setComputerMcpDraftSignal(null);
  return true;
}

export function clearComputerMcpDraftRequest(): void {
  setComputerMcpDraftSignal(null);
  computerMcpDraftCount = 0;
  computerMcpDraftConsumed = 0;
}

// A one-shot request from a failure link or image warning to open a specific
// Model's configuration dialog inside Settings → Models.
export interface ModelConfigRequest {
  seq: number;
  model: string;
  scope?: ProviderScope;
}

const [modelConfigRequestSignal, setModelConfigRequest] = createSignal<ModelConfigRequest | null>(
  null,
);
let modelConfigSeq = 0;
let modelConfigConsumed = 0;

export function requestModelConfig(model: string, scope?: ProviderScope): void {
  modelConfigSeq += 1;
  setModelConfigRequest({ seq: modelConfigSeq, model, ...(scope ? { scope } : {}) });
}

export function modelConfigRequest(): ModelConfigRequest | null {
  const request = modelConfigRequestSignal();
  return request && request.seq > modelConfigConsumed ? request : null;
}

// Scoped links must never fall through to a same-named Model someone else
// owns. Historical unscoped names prefer the shared scope.
export function modelConfigTarget(request: ModelConfigRequest, models: Model[]) {
  const candidates = request.scope
    ? models.filter((model) => (model.scope ?? "space") === request.scope)
    : models;
  if (request.model === "__default__") {
    return candidates.find((model) => model.scope !== "personal" && model.is_default);
  }
  return (
    candidates.find((model) => model.id === request.model) ??
    candidates.find((model) => model.name === request.model && model.scope !== "personal") ??
    candidates.find((model) => model.name === request.model)
  );
}

export function consumeModelConfig(seq: number): boolean {
  if (seq <= modelConfigConsumed) return false;
  modelConfigConsumed = seq;
  return true;
}

/** Drops any pending Model configuration target when the signed-in session leaves. */
export function clearModelConfigRequest(): void {
  setModelConfigRequest(null);
  modelConfigConsumed = modelConfigSeq;
}

// A one-shot request from another surface (the Automations page's throttled
// row) to open one folded Preferences group. The request stays pending until
// the dialog shows Preferences and consumes it, so it survives a cold open
// without replaying on a later visit.
export interface PreferencesAnchorRequest {
  request: number;
  anchor: PreferencesFocusAnchor;
}

const [preferencesAnchorSignal, setPreferencesAnchorSignal] =
  createSignal<PreferencesAnchorRequest | null>(null);
let preferencesAnchorCount = 0;
let preferencesAnchorConsumed = 0;

export function requestPreferencesAnchor(anchor: PreferencesFocusAnchor): void {
  preferencesAnchorCount += 1;
  setPreferencesAnchorSignal({ request: preferencesAnchorCount, anchor });
}

export function preferencesAnchorRequest(): PreferencesAnchorRequest | null {
  const current = preferencesAnchorSignal();
  return current !== null && current.request > preferencesAnchorConsumed ? current : null;
}

export function consumePreferencesAnchor(requested: number): boolean {
  if (requested <= preferencesAnchorConsumed) return false;
  preferencesAnchorConsumed = requested;
  setPreferencesAnchorSignal(null);
  return true;
}

/** Drops a pending Preferences-anchor request when the signed-in surface leaves. */
export function clearPreferencesAnchorRequest(): void {
  setPreferencesAnchorSignal(null);
  preferencesAnchorCount = 0;
  preferencesAnchorConsumed = 0;
}
