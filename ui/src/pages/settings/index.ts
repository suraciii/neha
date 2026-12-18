// The settings page's public API: what the shell and the other surfaces read.

export {
  clearComputerAddRequest,
  effectiveSettingsSection,
  normalizeSettingsSection,
  requestComputerAdd,
  type SettingsSection,
} from "./model/settings";
export type { SettingsState } from "./model/store";
export { emptySettingsState } from "./model/store";
export { mergeEntries } from "./model/vault";
export { default as SettingsPage } from "./ui/SettingsPage";
