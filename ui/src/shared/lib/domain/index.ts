// Shared UI may read these generated wire shapes through the domain public
// API without importing the API layer directly.
export type { EntityRefKind, ResolvedEntity } from "@/shared/api";
export {
  type AttentionGroupCounts,
  type AttentionGroups,
  type AttentionGroupsInput,
  type AttentionMuteScope,
  type AttentionSheetTarget,
  attentionScopeMuted,
  EMPTY_ATTENTION_GROUPS,
  type OutcomeDeliverable,
  outcomeDeliverables,
  projectAttentionGroups,
} from "./attentionGroups";
export {
  attentionId,
  boardRequestBoard,
  boardRequestSummary,
  boardRequestsFor,
  canUseBoardRequests,
  locateBoardRequestTask,
  locateRequestTask,
  type TaskRequestItem,
  type TaskRequestKind,
  taskRequestEntries,
} from "./boardRequests";
export {
  assignableBoardBots,
  type BoardFocus,
  type BoardFocusRequest,
  boardRole,
  canDeleteBoardFile,
  canManageBoard,
  canManageBoardTask,
  canPostBoard,
  canReadBoard,
  revokedBoardIdForViewer,
} from "./boards";
export {
  BOT_COLOURS,
  BOT_PICTURE_COLOURS,
  type BotColour,
  botColour,
  botInkColour,
  hashName,
  isBotColour,
  pictureColour,
  randomBotColour,
} from "./botColour";
export { compareBotIds, orderBots } from "./botOrder";
export { activeChannelError, effectiveChannelStatus } from "./channelStatus";
export { isAndroidWebView, isDesktopShell } from "./clientPlatform";
export {
  CN_DIRECT_VENDOR_IDS,
  normalizeVendorTerm,
  POPULAR_VENDOR_LIMIT,
  POPULAR_VENDOR_ORDER,
  popularVendorLimit,
  popularVendorOrder,
  VENDOR_ALIASES,
  VENDOR_PRODUCT_ALIASES,
  vendorAliases,
  vendorDisplayName,
  vendorDocUrl,
  vendorMatchedAlias,
  vendorMatchesQuery,
  ZH_POPULAR_VENDOR_LIMIT,
  ZH_POPULAR_VENDOR_ORDER,
  ZH_VENDOR_DISPLAY_NAMES,
} from "./cnProviders";
export { documentPreviewEnabled, setDocumentPreviewEnabled } from "./documentPreview";
export {
  BARE_ENTITY_LIMIT,
  type EntityLinkTarget,
  type EntityLinkTextSegment,
  findBareEntityIds,
  formatEntityLink,
  isReadableEntityLabel,
  parseEntityLink,
  splitBareEntityIds,
} from "./entityLink";
export { externalLink } from "./externalLink";
export { canManageGroup, canManageTask, canPostGroup } from "./groupAuthority";
export { type InvitationKind, type InvitationLink, readInvitationLink } from "./invitationLink";
export {
  deprecated,
  type FieldSource,
  fieldSource,
  hasOverrides,
  maxOutputIsAuto,
  metadataUnavailable,
  modelFieldSource,
  protocolAllowsUnsetMaxOutput,
  protocolServesSpeech,
  sourceOf,
} from "./modelMetadata";
export { isSoloOwnerBoard, isSoloOwnerContainer, isSoloOwnerGroup } from "./soloContainer";
export {
  type TaskOpenOptions,
  type TaskOpenOrigin,
  type TaskSourceKind,
  type TaskTarget,
  taskTargetFor,
} from "./taskCard";
export {
  type TaskPermissions,
  taskBotOwner,
  taskPermissions,
} from "./taskPermissions";
export {
  assignableBots,
  BOARD_TASK_LANES,
  type BoardTaskLane,
  boardTaskLane,
  boardTaskPriority,
  cleanTaskTitleText,
  deriveTaskLiveActivity,
  groupThreadRunSignals,
  inferThreadTaskTitle,
  isActiveTaskState,
  isLiveInfoNotRunning,
  isTaskUnattended,
  NOT_RUNNING_GRACE_MS,
  noTaskFilter,
  openNeeds,
  type PlainGroupReadyPlan,
  planPlainGroupReady,
  type ResolveTaskLiveOptions,
  resolveTaskLiveInfo,
  sortBoardTasks,
  TASK_STATES,
  type TaskFilter,
  type TaskLiveActivity,
  type TaskLiveInfo,
  type TaskLiveSignals,
  type TaskStateTone,
  taskDisplayTitle,
  taskExecutor,
  taskFilterActive,
  taskFilterAssignees,
  taskFilterCount,
  taskFilterTags,
  taskMatchesFilter,
  taskResultId,
  taskStalledAge,
  taskStateLabelKey,
  taskStateTone,
  tasksById,
  taskTags,
  taskTitle,
  unknownNeeds,
} from "./tasks";
export {
  attentionEntryConversation,
  type ConversationWaitingAction,
  type ConversationWaitingSummary,
  compareWaitingEntries,
  conversationWaitingForMe,
  type GroupWaiting,
  groupWaitingForMe,
  SUMMON_KIND_KEYS,
  type SummonKindValue,
  summonActionLabel,
  summonKindKey,
  summonKindLabel,
  WAITING_KIND_KEYS,
  WAITING_ORDER,
  type WaitingKind,
  waitingKindActionKey,
  waitingKindActionLabel,
  waitingPriority,
  waitingSummaryLabel,
} from "./waiting";
export {
  classifyWidgetLink,
  ENTITY_KIND_LABEL_KEYS,
  safeWidgetExternalUrl,
  type WidgetLinkTarget,
} from "./widgetLink";
export {
  createWidgetLinkController,
  defaultHasUserActivation,
  type WidgetLinkController,
  type WidgetLinkControllerOptions,
  type WidgetLinkPending,
  type WidgetLinkResolver,
} from "./widgetLinks";
