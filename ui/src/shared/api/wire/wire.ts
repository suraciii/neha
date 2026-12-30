// The client's view of the wire.
//
// The shapes the Space sends are generated from the Rust definitions into
// `src/generated` and re-exported here under the names the client reads, so a
// wire change starts in Rust. `just wire-types` regenerates the files and
// fails when the committed ones differ.
//
// The command answers come from the generated `CommandResultMap`, so a call
// site's result type is the Space's own response type. The types below that
// are not re-exported have no Rust counterpart: values the client derives from
// events and the HTTP push bodies.

import type { CatalogRefresh, CatalogStatus } from "@/generated/catalog";
import type {
  AutomationCreateResult,
  AutomationFireResult,
  AutomationWebhookSecretResult,
  BoardFileDeleteResult,
  BoardLibraryResult,
  BotTempChatRevokeResult,
  BotTempChatStatusResult,
  BotTemplateExportResult,
  BotTemplateImportResult,
  BotTemplatePluginState,
  BotTemplatePluginStatus,
  BotTemplatePreviewResult,
  BotTemplatePublishResult,
  BotTemplateRevokeResult,
  BotTemplateStatusResult,
  ComputerUpdateNotice,
  ConversationReadState,
  FeatureFlagDetailView,
  FeatureFlagsResult,
  LabFlagView,
  LabsSetResult,
  ReadMarkAllThreadsResult,
  ReadMarkResult,
  ReadStateListResult,
  RelevantPreview,
  ThreadReadWatermark,
  UnreadThreadSummary,
} from "@/generated/commands";
import { spaceEndpoints } from "@/generated/endpoints";
import type { ErrorCode } from "@/generated/error";
import type { FlagReason, FlagStage, LabsScope } from "@/generated/flags";
import type { PathStyle } from "@/generated/folder";
import type { DeploymentConfig, HostErrorCode } from "@/generated/host";
import type { Role } from "@/generated/identity";
import type {
  ActionStatus,
  AppContextEntry,
  ApprovalApp,
  ApprovalMode,
  ApprovalScope,
  Author,
  AutomationOutcome,
  AutomationTrigger,
  AutomationUpdate,
  BotAccess,
  BotTemplateCardMode,
  BotTemplateCardReference,
  CardData,
  Caution,
  ComputerSharing,
  ComputerUpdatePolicy,
  ControlAnswer,
  EventKind,
  RecordEvent as GeneratedRecordEvent,
  GroupPrincipal,
  GroupRole,
  Handoff,
  InFlightMode,
  LabsFlagSet,
  LocalExecutionPolicy,
  MemoryKind,
  MemoryScope,
  MemorySourceKind,
  NotificationScope,
  OutgoingDraft,
  OutgoingDraftBinding,
  OutgoingDraftKind,
  OutgoingDraftValues,
  PageAccess,
  PageCardReference,
  PlanEntry,
  PlanState,
  PromoteWidgetResult,
  QuestionDecision,
  QuestionInput,
  RunOrigin,
  RunStatus,
  RunWaitReason,
  ScreenGeometry,
  SkillLibrary,
  SkillSaveCardReference,
  SkillSaveCardState,
  SkillSaveReason,
  SshAuthKind,
  SshComputerConfig,
  TaskState,
  VaultBots,
  VaultFieldFormat,
  VaultFieldSpec,
  VaultFieldType,
  VaultKind,
  VaultRequestGranted,
  VaultSchema,
  VaultTemplate,
  VaultVariable,
  ViewCardAction,
  ViewCardBadgeTone,
  ViewCardInput,
  ViewCardMeterTone,
  ViewCardNode,
  ViewCardTab,
  ViewCardTone,
  WebActivityKind,
  WebActivityRecord,
  WebhookAuthMode,
  WebSource,
  WidgetCardInput,
  WidgetLib,
  WidgetTheme,
  ApprovalReason as WireApprovalReason,
} from "@/generated/record";

// The `skill_save` Card's payload and vocabulary, as the record generates them.
export type {
  ConversationReadState,
  ReadMarkAllThreadsResult,
  ReadMarkResult,
  ReadStateListResult,
  RelevantPreview,
  SkillLibrary,
  SkillSaveCardReference,
  SkillSaveCardState,
  SkillSaveReason,
  ThreadReadWatermark,
  UnreadThreadSummary,
};

import type {
  ApprovalAudienceView,
  ApprovalExceptionView,
  ApprovalReviewContext,
  AutomationFireView,
  AutomationView,
  BoardView,
  BotTombstone,
  BotView,
  CanvasView,
  ChatStatus,
  ChatView,
  ComputerFeature,
  ComputerUpdateCapability,
  ComputerUpdateProgress,
  ComputerUpdateStatus,
  ComputerView,
  GroupMemberView,
  GroupRunSummary,
  GroupView,
  LastMessagePreview,
  MemoryView,
  MessageView,
  ModelView,
  PlatformPermission,
  ProviderView,
  RunWaitView,
  SshStatus,
  StepView,
  TaskView,
  ThreadSummary,
  UpdateStage,
  UpdateUnavailableReason,
  UserView,
  BotUsage as WireBotUsage,
  QuestionView as WireQuestionView,
} from "@/generated/state";
import type {
  ActionDetail,
  BotConcurrency,
  BotPicture,
  BotPictureColour,
  BotResponseMode,
  BotTempChatCreate,
  BotTempChatRevoke,
  BotTempChatStatus,
  BotTemplateExport,
  BotTemplateImport,
  BotTemplatePreview,
  BotTemplatePublish,
  BotTemplateRevoke,
  BotTemplateStatus,
  CatCoatsId,
  CatEarsId,
  ClientFrame,
  CommandCall,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  ContainerKind,
  DirectoryEntryView,
  DirectorySearchView,
  EntityRefKind,
  EntityResolve,
  EntityResolveQuery,
  EntityResolveResult,
  FileSummary,
  GrokbotGaze,
  GrokbotShape,
  GummyMaterial,
  IndexEntryView,
  LabsSet,
  LibraryPageCursor,
  LibraryPinKey,
  LibraryPinKind,
  McpUrlPreviewRequest,
  McpUrlPreviewView,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSet,
  ModelSource,
  PageLibraryView,
  PageSummary,
  PageView,
  PixelGuildCompanion,
  PixelGuildVariant,
  PluginBrowseView,
  PluginIndexView,
  PluginSetup,
  PluginView,
  ProviderAdd,
  ProviderDiscoveryMode,
  ProviderProtocol,
  ResolvedEntity,
  RunContextBreakdown,
  RunContextResult,
  RunItemDetail,
  RunItemDetailResult,
  RunItemTarget,
  RunList,
  RunListItem,
  RunListResult,
  RunSummary,
  RunSummaryAction,
  RunSummaryActionCount,
  RunTrace,
  RunTraceResult,
  Search,
  SearchCursor,
  SearchGroup,
  SearchKind,
  SearchResult,
  SearchResults,
  ServerFrame,
  SkillUpdate,
  SshAuthInput,
  StepReasoningDetail,
  StoredWebSearchConfig,
  Thinking,
  ThinkingLevel,
  ThinkingOverride,
  TraceAction,
  TraceDirection,
  TraceReasoning,
  TraceStep,
  TraceText,
  UrlInstallRequest,
  UrlPluginInput,
  UrlPreviewRequest,
  UrlPreviewView,
  UrlToolView,
  VaultGrant,
  VaultSet,
  VaultSubmission,
  VaultUpdate,
  WebSearchConfigView,
  WebSearchMode,
  WebSearchProviderKind,
  WebSearchSettingsView,
  WebSearchTestResult,
  WindowPreviewState,
  WindowPreviewView,
  MessageSendResult as WireMessageSendResult,
} from "@/generated/surface";
import { USER_ACTIVE_ERROR_CODE } from "@/generated/surface";
import type {
  BotTemplate,
  BotTemplatePlugin,
  BotTemplateReference,
  BotTemplateSkill,
  BotTemplateSkillScript,
  BotTemplateSummary,
  TemplateSecretHit,
  TemplateSecretRule,
  TemplateSecretSeverity,
} from "@/generated/template";
import type {
  AccountCreditSummary,
  BotUsageRow,
  ComputerUsageRow,
  DailyUsagePoint,
  MemberQuotaMode,
  MemberQuotaStatus,
  MemberUsageRow,
  ModelPricing,
  ModelUsageRow,
  OriginUsageRow,
  PricingStatus,
  ProviderScope,
  QuotaStatusResult,
  SpaceQuotaDefaultSet,
  SpaceQuotaGetResult,
  SpaceQuotaMemberSet,
  TierPricing,
  UnpricedModelHint,
  Usage,
  UsageCallKind,
  UsageKindFilter,
  UsagePeriod,
  UsageQueryScope,
  UsageSummaryRequest,
  UsageSummaryResult,
} from "@/generated/usage";

export { PROTOCOL_VERSION, USER_ACTIVE_ERROR_CODE } from "@/generated/surface";

export type {
  AccountCreditSummary,
  ActionDetail,
  ActionStatus,
  AppContextEntry,
  ApprovalApp,
  ApprovalAudienceView,
  ApprovalExceptionView,
  ApprovalMode,
  ApprovalReviewContext,
  ApprovalScope,
  Author,
  AutomationCreateResult,
  AutomationFireResult,
  AutomationFireView,
  AutomationOutcome,
  AutomationTrigger,
  AutomationUpdate,
  AutomationView,
  AutomationWebhookSecretResult,
  BoardFileDeleteResult,
  BoardLibraryResult,
  BotAccess,
  BotConcurrency,
  BotPicture,
  BotPictureColour,
  BotTempChatCreate,
  BotTempChatRevoke,
  BotTempChatRevokeResult,
  BotTempChatStatus,
  BotTempChatStatusResult,
  BotTemplate,
  BotTemplateCardMode,
  BotTemplateCardReference,
  BotTemplateExport,
  BotTemplateExportResult,
  BotTemplateImport,
  BotTemplateImportResult,
  BotTemplatePlugin,
  BotTemplatePluginState,
  BotTemplatePluginStatus,
  BotTemplatePreview,
  BotTemplatePreviewResult,
  BotTemplatePublish,
  BotTemplatePublishResult,
  BotTemplateReference,
  BotTemplateRevoke,
  BotTemplateRevokeResult,
  BotTemplateSkill,
  BotTemplateSkillScript,
  BotTemplateStatus,
  BotTemplateStatusResult,
  BotTemplateSummary,
  BotTombstone,
  BotUsageRow,
  CanvasView,
  CatalogRefresh as CatalogRefreshResult,
  CatalogStatus,
  CatCoatsId,
  CatEarsId,
  Caution,
  ChatStatus,
  ClientFrame,
  CommandCall,
  ComputerFeature,
  ComputerSharing,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  ComputerUpdateCapability,
  ComputerUpdateNotice,
  ComputerUpdatePolicy,
  ComputerUpdateProgress,
  ComputerUpdateStatus,
  ComputerUsageRow,
  ComputerView as Computer,
  ContainerKind,
  ControlAnswer,
  DailyUsagePoint,
  DirectoryEntryView,
  DirectorySearchView,
  EntityRefKind,
  EntityResolve,
  EntityResolveQuery,
  EntityResolveResult,
  ErrorCode,
  EventKind,
  FeatureFlagDetailView,
  FeatureFlagsResult,
  FileSummary,
  FlagReason,
  FlagStage,
  GrokbotGaze,
  GrokbotShape,
  GroupMemberView,
  GroupPrincipal,
  GroupRole,
  GroupRunSummary,
  GummyMaterial,
  Handoff,
  HostErrorCode,
  IndexEntryView,
  InFlightMode,
  LabFlagView,
  LabsFlagSet,
  LabsScope,
  LabsSet,
  LabsSetResult,
  LastMessagePreview,
  LibraryPageCursor,
  LibraryPinKey,
  LibraryPinKind,
  LocalExecutionPolicy,
  McpUrlPreviewRequest,
  McpUrlPreviewView,
  MemberQuotaMode,
  MemberQuotaStatus,
  MemberUsageRow,
  MemoryKind,
  MemoryScope,
  MemorySourceKind,
  MemoryView as Memory,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelPricing,
  ModelSet,
  ModelSource,
  ModelUsageRow,
  NotificationScope,
  OriginUsageRow,
  OutgoingDraft,
  OutgoingDraftBinding,
  OutgoingDraftKind,
  OutgoingDraftValues,
  PageAccess,
  PageCardReference,
  PageLibraryView,
  PageSummary,
  PageView,
  PixelGuildCompanion,
  PixelGuildVariant,
  PlanEntry,
  PlanState,
  PlatformPermission,
  PluginBrowseView,
  PluginIndexView,
  PluginSetup,
  PluginView,
  PricingStatus,
  PromoteWidgetResult,
  ProviderAdd,
  ProviderDiscoveryMode,
  ProviderProtocol,
  ProviderScope,
  QuestionDecision,
  QuestionInput,
  QuotaStatusResult,
  ResolvedEntity,
  Role,
  RunContextBreakdown,
  RunContextResult,
  RunItemDetail,
  RunItemDetailResult,
  RunItemTarget,
  RunList,
  RunListItem,
  RunListResult,
  RunOrigin,
  RunStatus,
  RunSummary,
  RunSummaryAction,
  RunSummaryActionCount,
  RunTrace,
  RunTraceResult,
  RunWaitReason,
  RunWaitView as RunWait,
  ScreenGeometry,
  Search,
  SearchCursor,
  SearchGroup,
  SearchKind,
  SearchResult,
  SearchResults,
  ServerFrame,
  SpaceQuotaDefaultSet,
  SpaceQuotaGetResult,
  SpaceQuotaMemberSet,
  SshAuthInput,
  SshAuthKind,
  SshComputerConfig,
  SshStatus,
  StepReasoningDetail,
  StepView as RunStepView,
  StoredWebSearchConfig,
  TaskState,
  TemplateSecretHit,
  TemplateSecretRule,
  TemplateSecretSeverity,
  Thinking,
  ThinkingLevel,
  ThinkingOverride,
  ThreadSummary,
  TierPricing,
  TraceAction,
  TraceDirection,
  TraceReasoning,
  TraceStep,
  TraceText,
  UnpricedModelHint,
  UpdateStage,
  UpdateUnavailableReason,
  UrlInstallRequest,
  UrlPluginInput,
  UrlPreviewRequest,
  UrlPreviewView,
  UrlToolView,
  Usage,
  UsageCallKind,
  UsageKindFilter,
  UsagePeriod,
  UsageQueryScope,
  UsageSummaryRequest,
  UsageSummaryResult,
  UserView as User,
  VaultBots,
  VaultFieldFormat,
  VaultFieldSpec,
  VaultFieldType,
  VaultGrant,
  VaultKind,
  VaultRequestGranted,
  VaultSchema,
  VaultSet,
  VaultSubmission,
  VaultTemplate,
  VaultUpdate,
  VaultVariable,
  ViewCardAction,
  ViewCardBadgeTone,
  ViewCardInput,
  ViewCardMeterTone,
  ViewCardNode,
  ViewCardTab,
  ViewCardTone,
  WebActivityKind,
  WebActivityRecord,
  WebhookAuthMode,
  WebSearchConfigView,
  WebSearchMode,
  WebSearchProviderKind,
  WebSearchSettingsView,
  WebSearchTestResult,
  WebSource,
  WidgetCardInput,
  WidgetLib,
  WidgetTheme,
  WindowPreviewState,
  WindowPreviewView,
};

export type Provider = Omit<ProviderView, "scope" | "enabled"> & {
  scope?: ProviderScope;
  // Records and fixtures written before the enabled field read as enabled.
  enabled?: boolean | null;
};
export type Model = Omit<ModelView, "scope"> & { scope?: ProviderScope };
export type BotUsage = Omit<
  WireBotUsage,
  | "total_cost_micro_usd"
  | "last_7_days_cost_micro_usd"
  | "last_30_days_cost_micro_usd"
  | "cache_savings_micro_usd"
> & {
  total_cost_micro_usd?: number;
  last_7_days_cost_micro_usd?: number;
  last_30_days_cost_micro_usd?: number;
  cache_savings_micro_usd?: number;
};

export type SkillUpdateInput = SkillUpdate;

export type ResponseMode = BotResponseMode;
export type Bot = Omit<BotView, "response_mode" | "usage"> & {
  viewer_chat?: string | null;
  // `bot_list` marks the Bot the caller resolves as Primary.
  primary?: boolean;
  // Added by the Group response-mode contract; older records default to mentions.
  response_mode?: ResponseMode;
  usage: BotUsage;
};
export type Chat = ChatView & {
  // `chat_list` carries the Bot identity so a retained Chat stays readable
  // after its Bot leaves the usable Bot list. Older records and fixtures omit
  // these fields and keep the normal usable behavior.
  bot_name?: string;
  bot_picture?: BotPicture | null;
  bot_usable?: boolean;
};
export type Group = Omit<GroupView, "deleted_bots" | "archived"> & {
  deleted_bots?: BotTombstone[];
  archived?: boolean;
};
// Older records and fixtures predate the routing fields. The runtime treats
// their absence as no address, while new Group Messages carry resolved ids.
export type Message = Omit<MessageView, "runs" | "mentions" | "all_bots" | "handoff"> & {
  runs?: string[] | null;
  mentions?: string[] | null;
  all_bots?: boolean | null;
  handoff?: Handoff | null;
};
export type Card = CardData;
// The Space's projections are generated from Rust; re-export them here.
export type { BoardView, TaskView };

export type QuestionView = WireQuestionView & {
  closed?: boolean;
  // Viewer-relative authority fields the Space adds to question reads and
  // live request projections. Absent on a Space that predates them.
  direct?: boolean;
  can_answer?: boolean;
  waiting_on?: string;
};

// Chat and Group are distinct Conversation kinds. The tag is optional because
// the Chat and Group read commands answer the untagged view shapes.
export type Conversation = (Chat & { kind?: "chat" }) | (Group & { kind?: "group" });
export const isGroup = (conversation: Conversation): conversation is Group =>
  "members" in conversation;

// A Local Computer can declare a screen capability before the Space can open
// it. Only a Hosted Computer's screen is available to this client.
export function computerOffersScreen(computer: ComputerView | null | undefined): boolean {
  return computer?.kind === "hosted" && computer.screen === true;
}

// A Space that runs worker-backed Hosted Computers meters their running time.
// The answer may omit `compute_supported` while a Space predates the field, so
// the long-standing worker capability remains the fallback.
export function computerComputeSupported(
  capability: ComputerCapability | null | undefined,
): boolean {
  return capability?.compute_supported === true || capability?.hosted_computers === true;
}

// Whether the Deployment runs in Local Mode (desktop or `neha serve --local`).
export function isLocalDeployment(deployment: DeploymentConfig | null | undefined): boolean {
  return deployment?.deployment_mode === "local";
}

// Whether a SingleOrigin Local Space is loopback-only, with no external Remote
// Access origin enabled. Multi-space or remotely reachable Local Spaces keep
// full remote-facing account and membership controls.
export function isLocalLoopbackOnly(deployment: DeploymentConfig | null | undefined): boolean {
  return (
    deployment?.deployment_mode === "local" &&
    deployment.address_mode === "single_origin" &&
    deployment.connect_enabled !== true &&
    !deployment.external_origin
  );
}

// Whether this is a personal Local Deployment with a single member. The Local
// desktop edition is for one person, so its views drop the multi-human
// collaboration shell while keeping multi-Bot Groups and Boards. A Local Space
// that already holds other members keeps every collaboration surface;
// Remote Access is one person's own devices and changes nothing here.
export function isSoloLocal(
  deployment: DeploymentConfig | null | undefined,
  memberCount: number,
): boolean {
  return isLocalDeployment(deployment) && memberCount <= 1;
}

// The Console's own pages on a Hosted (Standalone or Cluster) Deployment: Your
// Spaces, received invitations, Account & security, and—for an Operator—Admin.
export type ConsoleSectionName = "spaces" | "invitations" | "billing" | "account" | "admin";

const SPACE_ADDRESS = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

function currentSpaceAddress(deployment: DeploymentConfig): string {
  if (deployment.address_mode !== "subdomain" || typeof window === "undefined") return "";
  const hostname = window.location.hostname.toLowerCase();
  const domain = deployment.domain
    .trim()
    .toLowerCase()
    .replace(/^\.+|\.+$/g, "");
  if (domain === "" || !hostname.endsWith(`.${domain}`)) return "";
  const label = hostname.slice(0, -(domain.length + 1));
  return SPACE_ADDRESS.test(label) ? label : "";
}

// The Console URL for any Account on a Hosted Deployment, at its root or at one
// section. Local Deployments have no Console, and a Deployment without a root
// origin has no address to link to.
export function consoleUrl(
  deployment: DeploymentConfig | null | undefined,
  section?: ConsoleSectionName,
): string | null {
  if (!deployment || isLocalDeployment(deployment)) return null;
  const root = deployment.root_origin.replace(/\/$/, "");
  if (root === "") return null;
  const url = section === undefined ? `${root}/console` : `${root}/console/${section}`;
  // A Space on its own subdomain names itself so the Console can offer the way
  // back to it; the Console only ever navigates to a listed active Space.
  const from = currentSpaceAddress(deployment);
  return from === "" ? url : `${url}?from=${from}`;
}

// A Group Approval is complete only for its Acting User. Every other member
// receives the bounded audience projection and can never answer it.
export type AudienceApproval = ApprovalAudienceView & {
  direct?: boolean;
  owner_only?: boolean;
};
export type GroupApproval = Approval | (AudienceApproval & { expired?: boolean });
export type GroupSendResult = WireMessageSendResult;
export type SendResult = GroupSendResult;

// One recorded event, generated from the Rust `Event` envelope and the tagged
// `EventData` union: narrowing `event.kind` narrows `event.data` to that
// kind's payload (or the audience-projected payload below).
type ApprovalDecidedAudience = {
  approval: string;
  conversation: string;
  subagent_title?: string | null;
  thread?: string | null;
  decided: boolean | null;
  outgoing_draft?: OutgoingDraftValues | null;
  can_answer: boolean;
};
type ApprovalExpiredAudience = {
  approval: string;
  conversation: string;
  subagent_title?: string | null;
  thread?: string | null;
  expired: true;
  can_answer: boolean;
};
type ProjectedRecordEvent<E extends { kind: string; data: unknown }> = E extends {
  kind: "neha.approval.requested";
}
  ? Omit<E, "data"> & { data: E["data"] | ApprovalAudienceView }
  : E extends { kind: "neha.approval.decided" }
    ? Omit<E, "data"> & { data: E["data"] | ApprovalDecidedAudience }
    : E extends { kind: "neha.approval.expired" }
      ? Omit<E, "data"> & { data: E["data"] | ApprovalExpiredAudience }
      : E extends { kind: "neha.board.deleted" }
        ? Omit<E, "data"> & { data: Omit<E["data"], "owner" | "groups"> }
        : E extends { kind: "neha.bot.updated" }
          ? Omit<E, "data"> & {
              data:
                | E["data"]
                | {
                    bot: string;
                    picture?: BotPicture | null;
                    description?: string | null;
                    clear_description?: boolean;
                  };
            }
          : E extends { kind: "neha.question.requested" }
            ? Omit<E, "data"> & {
                data: E["data"] & {
                  direct?: boolean;
                  can_answer?: boolean;
                  waiting_on?: string;
                };
              }
            : E;

export type RecordEvent = ProjectedRecordEvent<GeneratedRecordEvent>;

// Why a Bot asked before an action: the first use of the User's own Computer,
// the first run of a skill's script, the first call of an MCP server, or a rule
// the User set to be asked.
export type ApprovalReason = WireApprovalReason;

// The Approval card: `neha.approval.requested` carries the ask, and the
// approval listing adds the answer fields, so the answer fields stay optional
// and nullable: the event spells silence as an absent key, an empty answer as
// null.
export interface Approval {
  approval: string;
  run: string;
  bot: string;
  chat: string;
  thread?: string | null;
  subagent_title?: string | null;
  action: string;
  step: number;
  tool: string;
  // What the Bot asked for, under the tool's own argument names.
  arguments?: Record<string, unknown> | null;
  summary: string;
  reason: ApprovalReason;
  // The application an AppAccess or AppForeground card asks about. Older
  // records carry no application and keep their tool-based presentation.
  app?: ApprovalApp | null;
  // No rule could judge this action's form, so the Space asked instead.
  ambiguous?: boolean | null;
  rule?: string | null;
  // The cautions the User reads before allowing the action. A record written
  // before the cautions list carries none, and the client shows no caution.
  cautions?: Caution[] | null;
  // What an Always allow would cover; a missing field is a Space that does not
  // say, and null is a Space that says no lasting rule can be made. A
  // pre-upgrade Space sends the old sentence as a bare string, which the card
  // shows verbatim rather than guessing at.
  lasting_scope?: ApprovalScope | string | null;
  // The reader-safe copy of the scope. The raw scope stays exact for decisions.
  lasting_scope_display?: ApprovalScope | string | null;
  // The MCP server the action's tool belongs to, when it belongs to one.
  // The record names it by identifier; a card treats a tool as the server's
  // when this is set, whatever its name says.
  server?: string | null;
  // The skill script the action runs, when its tool is `run_skill_script`.
  script?: string | null;
  cwd?: string | null;
  // The target path style bound to the card's normalized scope. An older card
  // has none and can only allow its action once.
  path_style?: PathStyle | null;
  computer?: string | null;
  acting?: string | null;
  index?: number | null;
  call?: string | null;
  decided?: boolean | null;
  // Whether the answer this page saw made a lasting rule. The Space keeps it
  // on the event, not the card read, so a fresh history load has no field and
  // the Card falls back to its generic outcome word.
  decidedLasting?: boolean;
  // The Space-recorded offer deadline and outcome. Absent on an old Space.
  expires_at?: string | null;
  expired?: boolean;
  // The folder a grant answer covers, when the reason is a grant.
  grant_folder?: string | null;
  // The sentence Auto review gave for asking, when it raised the card.
  review_reason?: string | null;
  // Why a Review card asked for confirmation, derived from the Run's origin
  // and external taint.
  review_context?: ApprovalReviewContext | null;
  // Auto review was chosen but no review Model was usable, so the card asks
  // the User directly. Absent on records written before the field existed.
  review_unavailable?: boolean;
  // Auto review was chosen but the reviewer did not finish, so the card asks
  // the User. Absent on records written before the field existed.
  review_failed?: boolean;
  // The exact `http://` page origin pinned by a one-time approval for a
  // non-card Vault fill on an unencrypted page. Absent on every other card.
  http_fill_origin?: string | null;
  // The editable outgoing draft, when this card asks to send externally.
  outgoing_draft?: OutgoingDraft | null;
  // The final edited values the User sent, when the answer carried a draft.
  decided_outgoing_draft?: OutgoingDraftValues | null;
  // The cursor of `approval.requested`.
  seq?: string;
}

// One item that waits for the User in the attention list: a pending Approval, a
// pending credential request, or a takeover request. Each is its own entry, so a
// Chat with two of them needs two answers.
export type AttentionEntry =
  | {
      kind: "question";
      question: QuestionView;
      conversation: Chat | Group | null;
      // The Conversation id, even when it is a Board this page cannot resolve
      // into a Chat or Group.
      conversationId?: string | null;
      bot: string | null;
      botName: string;
      detail: string;
      // The User whose answer the request waits for, when the Space names one.
      waitingOn?: string | null;
    }
  | {
      kind: "approval";
      approval: GroupApproval;
      conversation: Chat | Group | null;
      conversationId?: string | null;
      bot: string | null;
      botName: string;
      // What the approval asks for, in the record's words.
      detail: string;
      // The User whose answer the request waits for, when the Space names one.
      waitingOn?: string | null;
    }
  | {
      kind: "credential";
      request: VaultRequest;
      conversation: Chat | Group | null;
      conversationId?: string | null;
      bot: string | null;
      botName: string;
      // What the request asks for, in the User's words.
      detail: string;
      // The User whose answer the request waits for, when the Space names one.
      waitingOn?: string | null;
    }
  | {
      kind: "control_request";
      // The Run that stands aside, and the wait that says why.
      run: string;
      wait: RunWaitView;
      conversation: Chat | Group | null;
      conversationId?: string | null;
      bot: string | null;
      botName: string;
      // What the request needs, in the User's words.
      detail: string;
      // The User whose answer the request waits for, when the Space names one.
      waitingOn?: string | null;
    };

// The resolved route a Group composer sends. Handwritten @names stay text; the
// picker's choices are member ids, and all-Bots remains a structured address
// even when a member is named “all”.
export interface MessageRoute {
  mentions?: string[];
  allBots?: boolean;
  replyTo?: string | null;
  // The Thread a Group reply belongs to (client-side scoping only, never sent).
  thread?: string | null;
}

// What a send left behind. `sent` names a Message the Space took, `failed` one
// the Space refused or never received, and `unknown` one whose delivery the
// client cannot confirm: the command may have reached the Space before its
// acknowledgement was lost.
export type SendOutcome = "sent" | "failed" | "unknown";

export interface UploadProgress {
  /** 1-based index of the File currently uploading. */
  index: number;
  /** Total number of Files in this upload batch. */
  total: number;
  /** File name currently uploading. */
  name: string;
  /** Whole byte-weighted percentage 0..100 across the batch. */
  percent: number;
}

export interface SendOptions {
  /** Reports live upload progress while Files upload before MessageSend. */
  onUploadProgress?: (progress: UploadProgress | null) => void;
  /** Aborts in-flight File uploads without recording a Message or error. */
  signal?: AbortSignal;
}

// What the Chat shows while its run has not finished.
export interface RunProgress {
  status: "queued" | "running";
  position?: number;
  busyElsewhere?: boolean;
}

// How one tool action of a Run is doing.
export type ToolStatus = "running" | "succeeded" | "failed" | "unknown";

// The screen action kind a viewer names while a Bot works a screen. It is
// narrower than the tool's arguments: only the kind and a pointer's point
// travel, never typed text, key chords, Vault entry names, or field keys.
// `unknown` is reserved for a panel's generic fallback; the parser reports
// `null` for a kind it does not know.
export type ScreenIntentKind =
  | "click"
  | "double_click"
  | "triple_click"
  | "right_click"
  | "move"
  | "drag"
  | "mouse_down"
  | "mouse_up"
  | "type"
  | "secret"
  | "key"
  | "scroll"
  | "cursor"
  | "wait"
  | "screenshot"
  | "unknown";

// What a screen action is doing, derived on the client from
// `neha.action.started` arguments so a viewer can show the Bot's current
// gesture and mark the point it names. It is never sent by Space.
export interface ScreenIntent {
  kind: ScreenIntentKind;
  // Where the action lands, when it names a pointer point. Only finite,
  // non-negative numbers become a point; the panel maps it into its view.
  point?: { x: number; y: number };
}

// One tool action the record reported for the Run the page follows.
export interface ToolAction {
  // The action's identifier.
  action: string;
  // The step that asked for it.
  step: number;
  // The tool's name.
  tool: string;
  // The MCP server that owns the tool, when one does. A page names an
  // external tool by its own name and a built-in one in its own language.
  server?: string | null;
  // The Computer the action ran on, when the record names one.
  computer?: string | null;
  // How it ended so far.
  status: ToolStatus;
  // Why it failed, when it did.
  error: string | null;
  // The picture the action made, as the digest of its Blob; null when it made
  // none.
  image: string | null;
  // What the action is doing on a screen, derived from `ActionStarted.arguments`
  // on the client and never sent by Space. A page keeps it on the action so a
  // viewer can show the Bot's current gesture while the action runs; an action
  // that is not a built-in screen action, or an older or malformed one, carries
  // none.
  screen?: ScreenIntent;
  // The action's human intent phrase, from the Space's authoritative summary
  // or the client's live extraction from `ActionStarted.arguments`.
  summary?: string | null;
  // A short deterministic result cue, such as a non-zero shell exit code or a
  // listing's entry count. Older answers and running actions may omit it.
  resultHint?: string | null;
  // The web sources a finished `web_search` call returned, derived on the
  // client from its output. Only the sources whose URL is http(s) enter the
  // list; an older Space, a running action, or another tool carries none.
  sources?: WebSource[];
  // The event time the action started, when known, for ordering the live
  // stream beside Subagent key nodes.
  at?: string | null;
  // The action waited for an Approval before it started, derived on the client
  // from the record's `neha.approval.requested` event and never sent by Space.
  // A live aggregation row starts anew at this action so the wait stays
  // visible; a Run restored from `run_show` carries no such mark.
  waited?: boolean;
}

// One Subagent key node shown in its parent Run's live action stream.
export interface SubagentActivity {
  // The child Run.
  run: string;
  // The title its parent gave it.
  title: string;
  // Where the child stands, from the record's own events.
  status: "running" | "succeeded" | "failed" | "stopped";
  // The event time the child was queued.
  at?: string | null;
  // The Bot that works the child Run.
  bot?: string | null;
}

// The web searches and page reads one step ran natively inside its Model
// reply, grouped by step. The Space records them on both the reply and the
// step, so the client keeps one list per step and shows each record once.
export interface WebActivityStep {
  step: number;
  activities: WebActivityRecord[];
}

const USER_ACTIVE_ERROR_PATTERN = new RegExp(`\\b${USER_ACTIVE_ERROR_CODE}(?::|$|\\s)`);

/**
 * Whether a failed `app_act` error string carries the daemon's cooperative
 * yield token (`USER_ACTIVE`), generated from Rust's `USER_ACTIVE_ERROR_CODE`.
 */
export function isUserActiveError(error: string | null | undefined): boolean {
  return typeof error === "string" && USER_ACTIVE_ERROR_PATTERN.test(error);
}

const MAX_WINDOW_PREVIEWS = 4;
const MAX_WINDOW_PREVIEW_INPUT = 16;

function previewText(value: unknown, limit: number): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  return text === "" ? null : text.slice(0, limit);
}

function previewTime(value: string | null): number {
  if (value === null) return 0;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

// Validates, deduplicates, sorts, and bounds untrusted wire window previews
// directly into the generated `WindowPreviewView` shape. A metadata-only window
// is keyed by its cleaned name and title; a pictured window is keyed by its
// stable opaque id.
export function windowPreviewsOf(value: unknown): WindowPreviewView[] {
  if (!Array.isArray(value)) return [];
  const byWindow = new Map<string, WindowPreviewView>();
  for (const raw of value.slice(0, MAX_WINDOW_PREVIEW_INPUT)) {
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) continue;
    const item = raw as Record<string, unknown>;
    const app_name = previewText(item.app_name, 200);
    const updated_at = previewText(item.updated_at, 64);
    const state = item.state;
    if (
      app_name === null ||
      updated_at === null ||
      !Number.isFinite(Date.parse(updated_at)) ||
      (state !== "observing" && state !== "acted")
    ) {
      continue;
    }
    const id = previewText(item.id, 256);
    const window_title = previewText(item.window_title, 500);
    const key = id ?? `${app_name}\u0000${window_title ?? ""}`;
    const next: WindowPreviewView = {
      ...(id ? { id } : {}),
      app_name,
      ...(window_title ? { window_title } : {}),
      state,
      updated_at,
    };
    const known = byWindow.get(key);
    if (!known || previewTime(updated_at) >= previewTime(known.updated_at)) {
      byWindow.set(key, next);
    }
  }
  return [...byWindow.values()]
    .sort((left, right) => previewTime(right.updated_at) - previewTime(left.updated_at))
    .slice(0, MAX_WINDOW_PREVIEWS);
}

export function normalizeWindowPreviews(
  previews: readonly WindowPreviewView[],
): WindowPreviewView[] {
  return windowPreviewsOf(previews);
}

/** The authenticated, same-origin picture route for one Run preview. */
export function windowPreviewUrl(run: string, preview: string, version?: string): string {
  const base = spaceEndpoints.runsByRunWindowPreviewsByPreview(run, preview);
  return version ? `${base}?v=${encodeURIComponent(version)}` : base;
}

// The Run the page follows: its steps, its tool actions, its plan, and the
// Files it produced, while it has any.
export interface RunActivity {
  // The Run this belongs to.
  run: string;
  // The Bot that works it. A Group has several, and each row names its own.
  bot?: string | null;
  // The newest step the record reported.
  step: number;
  // The actions the Run took, oldest first.
  actions: ToolAction[];
  // The web searches and page reads the Run's Models ran natively, one entry
  // per step, oldest first. Client-only: read from the reply and step events
  // and from `run_show` steps.
  webActivities?: WebActivityStep[];
  // The plan the Run holds now, oldest entry first; empty when it wrote none or
  // cleared it.
  plan: PlanEntry[];
  // The Files the Run produced, oldest first.
  files: string[];
  // Why the Run failed, when it did.
  error: string | null;
  // The stable class of the failure, for the reader's language and next
  // step; older records and events carry none and read the error text alone.
  errorCode?: string | null;
  // Whether the Run failed. A failed Run can carry no error text, and its
  // kept action rows may still say "running"; this client-only marker lets
  // the Screen stop naming a gesture once the Run is over.
  failed?: boolean;
  // The Group Thread this Run belongs to, when known. Client-only.
  threadId?: string | null;
  // Whether this Run was triggered by a Group root Message rather than a
  // Thread reply. Client-only.
  rootRun?: boolean;
  // The Space's whole-Run token total. The client only displays this value;
  // step and reply counters never contribute to it in the browser.
  usage: Usage | null;
  // Whether the acting User stopped the Run. A stopped Run keeps one quiet row
  // where its work showed, so the end is visible and never a silent reset.
  stopped?: boolean;
  // The event or local-observation time the Run started, used for the quiet
  // elapsed label after 10 seconds.
  startedAt?: string | null;
  // The milliseconds the Run worked before its current segment, banked by the
  // client each time the Run paused for an Approval or a Question so the wait
  // never counts and a resumed Run keeps its earlier work. Client-only: the
  // Space never sends it.
  activeMs?: number;
  // The Subagent key nodes this Run spawned, newest activity last.
  subagents?: SubagentActivity[];
  // The process-local application windows observed for this Run, newest first.
  // The Space sends metadata only; pictures use windowPreviewUrl.
  windowPreviews?: WindowPreviewView[];
  // The Run finished normally while its inline panel stayed open: the panel
  // keeps showing the frozen completed state until the reader closes it.
  completed?: boolean;
}

// How many entries of a Run's plan are done, out of all of them. A Chat list row
// shows it beside its Working mark.
export interface PlanProgress {
  done: number;
  total: number;
}

// One read of a Run's plan, and the plan word it was sent against. An answer
// whose Run gained a newer word, or a newer read, while it was on the way must
// not put an older list back.
export interface PlanRead {
  run: string;
  read: number;
  word: number;
}

// What a Chat's row shows about its latest Message. `at` is when the Space
// recorded that Message, so the row can name the time beside it.
export type Preview =
  { text: string; file: boolean; card?: boolean; at?: string } | { error: true } | null;

// One Chat channel as `/api/channels` lists it. The Space's Rust definition is
// the authority; the generated types keep the client's shapes aligned.
export type {
  ChannelAuthPoll,
  ChannelAuthStarted,
  ChannelSummary,
  ChannelsResponse,
  TelegramAuthStarted,
} from "@/generated/channel";

// The command answers, generated from the Rust response types.
import type { ComputerCapability, MessagePage, VaultRequest } from "@/generated/commands";

// Returns the `chat_read` / `conversation_read` page, or an empty page when
// the answer is missing.
export function unpackMessagePage(raw: MessagePage | null | undefined): MessagePage {
  if (raw && Array.isArray(raw.messages)) return raw;
  return { messages: [], has_more: false };
}

export type {
  ApprovalCard,
  ApprovalDecisionResult as Decision,
  ApprovalScopeDisplay,
  AttentionConversationKind,
  AttentionItem,
  AttentionKind,
  AttentionListResult,
  BoardTaskOutcome,
  BotCreateResult,
  BotListEntry,
  BotMoveResult,
  BotShowResult as BotResult,
  CatalogModelMatch,
  CatalogPreview,
  CatalogVendor,
  ChatOpenResult,
  CommandResultMap,
  ComputerCapability,
  ComputerMcpConfigResult,
  ComputerMcpTestResult,
  ComputerMcpTestTool,
  ControlDecision,
  DigestAckResult,
  DigestSnapshotResult,
  DigestSummarySource,
  EffectiveReviewModel,
  InstalledPlugin,
  McpAppCallResult,
  McpAppResourceResult,
  McpServer,
  McpTool,
  McpToolsResult,
  MemoryEntry,
  MemoryListResult as MemoryList,
  MessagePage,
  NotificationListResult as NotificationList,
  OutcomeFile,
  OutcomePage,
  PreviewModel,
  ProviderPreviewResult,
  ProviderTestResult,
  QuestionDecideResult as QuestionDecisionResult,
  ReviewModelSource,
  Rule,
  RunShowResult as RunView,
  RunStopResult,
  Skill,
  SkillDetail,
  SkillDetailScript,
  SkillDraftConfirmResult,
  SkillDraftDismissResult,
  SkillDraftScriptView,
  SkillDraftView,
  SkillSaveUndoResult,
  SkillUpdateSummary,
  SpaceConcurrencyUsage,
  SpaceLimitEntry,
  SpaceLimitSource,
  SpaceLimitsUpdateResult,
  SpaceLimitsView,
  SpaceSettings,
  SshProbeResult,
  SubagentListItem,
  SubagentStopResult,
  VaultDeclineResult,
  VaultEntry,
  VaultEntryResult as VaultUpdateResult,
  VaultEntryResult as VaultReplaceResult,
  VaultList,
  VaultRequest,
  VaultSubmitResult,
  VaultUse,
} from "@/generated/commands";
export type { AuthenticatorSetup } from "@/generated/host";
export type {
  BotView,
  ChatListEntry,
  ComputerMcpServerConfig,
  McpServerInfo,
  McpServerState,
  ModelView,
  ProviderView,
} from "@/generated/state";
export type {
  DeferredWakeCancel,
  DeferredWakeCancelResult,
  DeferredWakeItem,
  DeferredWakeList,
  DeferredWakeListResult,
  MessageSendResult,
} from "@/generated/surface";
export type * from "@/shared/http";
export { ProtocolError } from "@/shared/lib/errors";
