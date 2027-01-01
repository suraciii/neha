// The settings page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export {
  type ComputerDetailRequest,
  type ComputerMcpDraftRequest,
  clearComputerAddRequest,
  clearComputerDetailRequest,
  clearComputerMcpDraftRequest,
  clearModelConfigRequest,
  clearPreferencesAnchorRequest,
  computerDetailRequest,
  computerMcpDraftRequest,
  consumeComputerDetail,
  consumeComputerMcpDraft,
  effectiveSettingsSection,
  normalizeSettingsSection,
  type PreferencesFocusAnchor,
  requestComputerAdd,
  requestComputerDetail,
  requestComputerMcpDraft,
  requestModelConfig,
  requestPreferencesAnchor,
  type SettingsSection,
} from "./model/route";
export type { SettingsState, SharedSettingsReads } from "./model/store";
export { emptySettingsState } from "./model/store";
export { mergeEntries } from "./model/vault";
export type { SettingsSectionHead } from "./ui/SettingsDialog";
export {
  type CompanionSettingsController,
  createCompanionSettingsController,
} from "./ui/settings/companionSettings";
// The Settings dialog is a cold path: its model, views, and styles load on first open.
export const SettingsPage = lazy(() => import("./ui/SettingsPage"));
