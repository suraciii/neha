// The chat page's public API: what the shell and the other surfaces read.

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
export { emptyChatState } from "./model/store";
export type {
  ChatPageDeps,
  ChatPageSurface,
  ChatShellPorts,
  ChatThreadRequest,
} from "./model/surface";
export { createChatPageSurface } from "./model/surface";
export { default as AutomationsPage } from "./ui/AutomationsPage";
export { type BotPanelEntry, default as BotPanel } from "./ui/BotPanel";
export { default as ChatPage } from "./ui/ChatPage";
export { COMPUTER_PANEL_MEDIA } from "./ui/ComputerPanel";
export { default as DeleteBotDialog } from "./ui/DeleteBotDialog";
export { default as RunDetailsView } from "./ui/RunDetailsView";
export { default as WorkspaceFailure } from "./ui/WorkspaceFailure";
