// The Settings route's own authority: the section names a phone history entry
// or ActionTarget may carry, the section a chosen or addressed name resolves to
// in the current posture, and the one-shot request that opens the Computers
// add flow. The shell's route and the Settings dialog read the same rules, so
// these live apart from the Settings page's model and views.
import { createSignal } from "solid-js";
import type { ProviderScope } from "@/shared/api";

// What the Settings dialog lists: the Providers, the Models, the Computers, the
// Vault, the People, the Devices, the catalog, the reader's own account, or the
// theme this browser draws. The dialog shows one list of sections, and the
// chosen section beside it.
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
  | "space-labs"
  // Retired as a pane: never a navigation row. The name survives so a
  // historical ActionTarget, Card link, or phone history entry that names
  // General still resolves to the pane that owns its content now.
  | "general"
  | "vault"
  | "members"
  | "invitations"
  | "notifications"
  | "channels"
  | "account";

// A phone can keep a section name written by an older client. Read the name it
// means now rather than leaving the pane on a section this build removed.
export function normalizeSettingsSection(value: unknown): SettingsSection | null {
  if (value === "appearance" || value === "sending") return "preferences";
  if (value === "catalog") return "models";
  if (value === "personal-models") return "personal-models";
  if (value === "invitations") return "members";
  if (value === "devices") return "account";
  return value === "preferences" ||
    value === "approvals" ||
    value === "usage" ||
    value === "models" ||
    value === "space-usage" ||
    value === "computers" ||
    value === "space-computers" ||
    value === "space-labs" ||
    value === "general" ||
    value === "vault" ||
    value === "members" ||
    value === "notifications" ||
    value === "channels" ||
    value === "account"
    ? value
    : null;
}

// The sections a personal Local Space folds away: it has no Space-level
// governance pages, so every one of them lands on Preferences. A historical
// Local Space with more Members and every Hosted Deployment keep them. General
// is folded everywhere: its Space name and member governance live in Members,
// its model policies in Models, and its Automations pause on the Automations
// page, so a legacy General address lands on Members outside a personal Local
// Space and on Preferences inside one.
const SOLO_LOCAL_FOLDED_SECTIONS: ReadonlySet<SettingsSection> = new Set([
  "general",
  "members",
  "invitations",
  "space-usage",
  "space-computers",
  "space-labs",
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
  // Invitations and the retired General pane live inside Members everywhere
  // else, so a legacy anchor keeps landing on the pane that now owns it.
  return section === "invitations" || section === "general" ? "members" : section;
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
}

// A one-shot request from a failure link or image warning to open a specific
// Model's configuration page inside Settings → Models.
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
  return modelConfigRequestSignal();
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
