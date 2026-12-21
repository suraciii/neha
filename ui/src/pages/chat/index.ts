// The chat page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export { attentionId } from "./model/attention";
export { canCreateBotWith, personalBotModel } from "./model/botActions";
export { DEFAULT_CARD_CSP, MAX_CARD_BYTES } from "./model/cards";
export { computerIsOwnMachine, computerLabel } from "./model/computer";
export { type GroupMembersRequest, requestGroupView } from "./model/groupView";
export { PAGE_OPEN_REQUEST_TTL_MS, requestPageOpen } from "./model/pageOpen";
export { liveRetained } from "./model/reads";
export { ended } from "./model/runs";
export type { ChatRuntime } from "./model/runtime";
export { createChatRuntime } from "./model/runtime";
export type { ChatState } from "./model/store";
export { emptyChatState, setDraft } from "./model/store";
export type {
  ChatPageDeps,
  ChatPageSurface,
  ChatShellPorts,
  ChatThreadRequest,
} from "./model/surface";
export { createChatPageSurface } from "./model/surface";
// The cold surfaces below load their views and styles when first opened.
export const AutomationsPage = lazy(() => import("./ui/AutomationsPage"));
export type { BotPanelEntry } from "./ui/BotPanel";
export const BotPanel = lazy(() => import("./ui/BotPanel"));
export { default as ChatPage } from "./ui/ChatPage";
export { COMPUTER_PANEL_MEDIA } from "./ui/ComputerPanel";
export { default as DeleteBotDialog } from "./ui/DeleteBotDialog";
export const RunDetailsView = lazy(() => import("./ui/RunDetailsView"));
export { default as WorkspaceFailure } from "./ui/WorkspaceFailure";
