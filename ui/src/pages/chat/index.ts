// The chat page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export { liveActionSummary } from "./model/actionIntent";
export { attentionId } from "./model/attention";
export { canCreateBotWith, personalBotModel } from "./model/botActions";
export {
  BOT_TEMPLATE_CARD_KIND,
  BOT_TEMPLATE_FILE_SUFFIX,
  BOT_TEMPLATE_MEDIA_TYPE,
  type BotTemplate,
  type BotTemplateCardAction,
  type BotTemplateCardMode,
  type BotTemplateCardReference,
  type BotTemplateCardState,
  type BotTemplateCardStatus,
  type BotTemplateExportResult,
  type BotTemplateImportArgs,
  type BotTemplateImportResult,
  type BotTemplatePlugin,
  type BotTemplatePluginState,
  type BotTemplatePluginStatus,
  type BotTemplatePreviewResult,
  type BotTemplatePreviewSource,
  type BotTemplatePublishResult,
  type BotTemplateRevokeResult,
  type BotTemplateSkill,
  type BotTemplateStatusResult,
  type BotTemplateSummary,
  type BotTemplateUrlError,
  botTemplateCardReference,
  botTemplateExport,
  botTemplateImport,
  botTemplatePublish,
  botTemplateRevoke,
  botTemplateStatus,
  botTemplateUrlError,
  buildEditedBotTemplate,
  countTemplateScripts,
  deriveBotTemplateCardState,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  installedTemplatePlugins,
  latestDraftTemplateIsPublished,
  latestDraftTemplateIsRevoked,
  MAX_BOT_TEMPLATE_BYTES,
  parseBotTemplateBytes,
  parseBotTemplateValue,
  previewBotTemplate,
  saveBotTemplateFile,
  selectedTemplatePluginIds,
  serializeBotTemplate,
  softTemplateWarnings,
  type TemplateSecretHit,
  templateErrorText,
  templateLinkIsActive,
  templateLinkIsRevoked,
  templateLinkKind,
  unavailableTemplatePluginNames,
  uploadBotTemplateBytes,
} from "./model/botTemplate";
export { DEFAULT_CARD_CSP, MAX_CARD_BYTES } from "./model/cards";
export {
  computerIsOwnMachine,
  computerLabel,
  newBotComputerAvailable,
  newBotComputers,
} from "./model/computer";
export type { ConversationCache } from "./model/conversationCache";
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
  DirectInspectTarget,
} from "./model/surface";
export { createChatPageSurface } from "./model/surface";
export {
  createTemplateLinks,
  type TemplateLinks,
  type TemplateLinksDeps,
} from "./model/templateLinks";
export type { ThreadCache } from "./model/threadCache";
// The cold surfaces below load their views and styles when first opened.
export const AutomationsPage = lazy(() => import("./ui/AutomationsPage"));
export type { BotPanelIntent } from "./model/panels";
export type { BotPanelEntry } from "./ui/BotPanel";
export { default as ThreadTaskNotice } from "./ui/ThreadTaskNotice";
export type { ThreadTaskPresentation } from "./ui/threadTaskPresentation";
export const BotPanel = lazy(() => import("./ui/BotPanel"));
export { COMPUTER_PANEL_MEDIA } from "./model/panels";
// The plan quick look shares the one Run details overlay; the shell imports
// the source contract through this public entry.
export type { PlanPeekSource } from "./model/planPeek";
export { default as ChatPage } from "./ui/ChatPage";
export const DeleteBotDialog = lazy(() => import("./ui/DeleteBotDialog"));
export type { GroupAction } from "./ui/GroupActionDialog";
export const GroupActionDialog = lazy(() => import("./ui/GroupActionDialog"));
export const PlanPeekView = lazy(() => import("./ui/PlanPeekView"));
export const RunDetailsView = lazy(() => import("./ui/RunDetailsView"));
export const DirectRunDetailSheet = lazy(() => import("./ui/DirectRunDetailSheet"));
export const BotTemplateDrawer = lazy(() => import("./ui/BotTemplateDrawer"));
export type { BotTemplateImportReviewProps } from "./ui/BotTemplateImportReview";
export const BotTemplateImportReview = lazy(() => import("./ui/BotTemplateImportReview"));
export { default as WorkspaceFailure } from "./ui/WorkspaceFailure";
