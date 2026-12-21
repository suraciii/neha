// The settings page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export {
  type ComputerDetailRequest,
  clearComputerAddRequest,
  clearComputerDetailRequest,
  clearModelConfigRequest,
  computerDetailRequest,
  consumeComputerDetail,
  effectiveSettingsSection,
  normalizeSettingsSection,
  requestComputerAdd,
  requestComputerDetail,
  requestModelConfig,
  type SettingsSection,
} from "./model/route";
export type { SettingsState, SharedSettingsReads } from "./model/store";
export { emptySettingsState } from "./model/store";
export { mergeEntries } from "./model/vault";
// The Settings dialog is a cold path: its model, views, and styles load on first open.
export const SettingsPage = lazy(() => import("./ui/SettingsPage"));
