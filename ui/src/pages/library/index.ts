// The library page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export type { PluginAddUrlRequest } from "./model/focus";
export {
  clearPendingPluginAddUrl,
  clearPendingPluginFocus,
  pendingPluginAddUrl,
  pendingPluginFocus,
  requestPluginAddUrl,
  requestPluginFocus,
} from "./model/focus";
export type { LibrarySection, PluginsTab } from "./model/library";
export type { LibraryPageProps } from "./ui/LibraryPage";
// The Plugins page is a cold path: its model, views, and styles load on first open.
export const LibraryPage = lazy(() => import("./ui/LibraryPage"));
