// The client's view of the wire.
//
// The shapes the Space sends are generated from the Rust definitions into
// `src/generated` and re-exported here under the names the client reads, so a
// wire change starts in Rust. `just wire-types` regenerates the files and
// fails when the committed ones differ.
//
// The types below that are not re-exported have no Rust counterpart: command
// results the Space builds as JSON, the activity the client derives from
// events, and the `run_show` answer, which the Space bounds at read time.

import type { CatalogRefresh, CatalogStatus } from "@/generated/catalog";
import type { ErrorCode } from "@/generated/error";
import type { PathStyle } from "@/generated/folder";
import type { Account, Role } from "@/generated/identity";
import type {
  ActionStatus,
  AppContextEntry,
  ApprovalMode,
  ApprovalScope,
  Author,
  BotAccess,
  CardData,
  Caution,
  ComputerSharing,
  EventKind,
  RecordEvent as GeneratedRecordEvent,
  GroupPrincipal,
  GroupRole,
  Handoff,
  InFlightMode,
  MemoryKind,
  MemoryScope,
  MemorySourceKind,
  NotificationScope,
  PageAccess,
  PageCardReference,
  PlanEntry,
  PlanState,
  QuestionDecision,
  QuestionInput,
  RunOrigin,
  RunStatus,
  RunWaitReason,
  StandingOutcome,
  StandingTrigger,
  StandingWorkUpdate,
  TakeoverAnswer,
  TaskState,
  VaultBots,
  VaultKind,
  ApprovalReason as WireApprovalReason,
} from "@/generated/record";
import type {
  ActionView,
  ApprovalAudienceView,
  BoardView,
  BotTombstone,
  BotView,
  ChatStatus,
  ChatView,
  ComputerView,
  GroupMemberView,
  GroupRunSummary,
  GroupView,
  MemoryView,
  MessageView,
  ModelView,
  PlatformPermission,
  ProviderView,
  RuleView,
  RunWaitView,
  StandingWorkFireView,
  StandingWorkView,
  StepView,
  TaskView,
  ThreadSummary,
  UserView,
  BotUsage as WireBotUsage,
  QuestionView as WireQuestionView,
} from "@/generated/state";
import type {
  ActionDetail,
  BotPicture,
  BotResponseMode,
  ClientFrame,
  CommandCall,
  FileSummary,
  IndexEntryView,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSet,
  ModelSource,
  PackageBrowseView,
  PackageIndexView,
  PackageView,
  PageLibraryView,
  PageSummary,
  PageView,
  ProviderAdd,
  ProviderDiscoveryMode,
  ProviderProtocol,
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
  SearchGroup,
  SearchKind,
  SearchResult,
  SearchResults,
  ServerFrame,
  SkillUpdate,
  StepReasoningDetail,
  Thinking,
  ThinkingLevel,
  ThinkingOverride,
  TraceAction,
  TraceDirection,
  TraceReasoning,
  TraceStep,
  TraceText,
  VaultUpdate,
  MessageSendResult as WireMessageSendResult,
} from "@/generated/surface";
import type {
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
  SpaceCreditSummary,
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

export { PROTOCOL_VERSION } from "@/generated/surface";

export type {
  Account,
  ActionDetail,
  ActionStatus,
  AppContextEntry,
  ApprovalAudienceView,
  ApprovalMode,
  ApprovalScope,
  Author,
  BotAccess,
  BotPicture,
  BotTombstone,
  BotUsageRow,
  CatalogRefresh as CatalogRefreshResult,
  CatalogStatus,
  Caution,
  ChatStatus,
  ClientFrame,
  CommandCall,
  ComputerSharing,
  ComputerUsageRow,
  ComputerView as Computer,
  DailyUsagePoint,
  ErrorCode,
  EventKind,
  FileSummary,
  GroupMemberView,
  GroupPrincipal,
  GroupRole,
  GroupRunSummary,
  Handoff,
  IndexEntryView,
  InFlightMode,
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
  PackageBrowseView,
  PackageIndexView,
  PackageView,
  PageAccess,
  PageCardReference,
  PageLibraryView,
  PageSummary,
  PageView,
  PlanEntry,
  PlanState,
  PlatformPermission,
  PricingStatus,
  ProviderAdd,
  ProviderDiscoveryMode,
  ProviderProtocol,
  ProviderScope,
  QuestionDecision,
  QuestionInput,
  QuotaStatusResult,
  Role,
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
  Search,
  SearchGroup,
  SearchKind,
  SearchResult,
  SearchResults,
  ServerFrame,
  SpaceCreditSummary,
  SpaceQuotaDefaultSet,
  SpaceQuotaGetResult,
  SpaceQuotaMemberSet,
  StandingOutcome,
  StandingTrigger,
  StandingWorkFireView,
  StandingWorkUpdate,
  StandingWorkView,
  StepReasoningDetail,
  StepView as RunStepView,
  TakeoverAnswer,
  TaskState,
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
  Usage,
  UsageCallKind,
  UsageKindFilter,
  UsagePeriod,
  UsageQueryScope,
  UsageSummaryRequest,
  UsageSummaryResult,
  UserView as User,
  VaultBots,
  VaultKind,
  VaultUpdate,
};

export type Provider = Omit<ProviderView, "scope" | "enabled"> & {
  scope?: ProviderScope;
  // Records and fixtures written before the enabled field read as enabled.
  enabled?: boolean;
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

// The read-only answers of `catalog_show` and `provider_preview`. The Space
// builds these JSON values directly; each Model carries the same resolved
// fields as a stored Model without a record identity.
export type PreviewModel = Omit<Model, "id" | "provider" | "is_default"> & {
  source: ModelSource;
};

export interface CatalogPreview {
  vendor: string;
  protocol: ProviderProtocol;
  base_url: string | null;
  models: PreviewModel[];
  default_model: string | null;
}

export interface ProviderPreviewResult {
  protocol: ProviderProtocol;
  base_url: string;
  metadata_vendor: string | null;
  discovery_mode: ProviderDiscoveryMode;
  models: PreviewModel[];
  default_model: string | null;
}

// What `provider_test` answers. A probe is a read: a failed status is still a
// successful command, so the client shows the reason instead of an error.
export type ProviderTestStatus =
  | "ok"
  | "auth_failed"
  | "missing_v1"
  | "not_found"
  | "unreachable"
  | "server_error"
  | "unsupported_listing";

export interface ProviderTestResult {
  ok: boolean;
  status: ProviderTestStatus;
  http_status?: number;
  latency_ms?: number;
  model_count?: number;
  models?: string[];
  model_found?: boolean;
  suggested_base_url?: string;
  message?: string;
}

// The Space settings the client reads for policy rows and for the thinking
// level a Bot actually runs at when it follows the Space default.
export interface SpaceSettings {
  your_spaces_url: string | null;
  // The hosting directory's name for this Space. A Local Space and an older
  // Space answer no name, and the client falls back to the host.
  space_name?: string | null;
  space_id?: string | null;
  welcome_bot: boolean;
  standing_work_paused: boolean;
  allow_personal_providers?: boolean;
  default_thinking?: ThinkingLevel | null;
  default_thinking_preference?: ThinkingLevel | null;
}

// What the Space's record now says beyond the generated shapes above. The
// fields travel on the wire the same way the generated ones do; the generated
// files are rebuilt from the Rust definitions with `just wire-types`, and until
// then the client states the additions here, beside the shapes they extend.

// The one-time answer of `authenticator_start`, generated from the Control
// Plane's DTO. Neither value can be read back from the Space, so the Account
// section keeps them only while it confirms one.
export type { AuthenticatorSetup } from "@/generated/host";

// What `takeover_decide` answers. The pressed answer may have been stale, so
// the client follows the state this carries instead of the button it pressed.
export interface TakeoverDecision {
  run: string;
  request?: string;
  status: "taking_control" | "declined" | "stale_request" | "already_resolved";
  run_status?: RunStatus;
  // The wait the Run has after the answer; `null` when it continues.
  waiting?: RunWaitView | null;
  message?: string;
  text?: string;
}
// One lasting rule as `rule_list` answers it. The generated view carries the
// identifiers a rule stores; the read adds the names behind them — the skill's
// and the MCP server's — so a reader shows the name it can check against the
// library instead of an identifier.
export interface Rule extends RuleView {
  // The name of the skill a `run_skill_script` rule runs, when the Space can
  // still find it. The record holds the identifier only.
  skill_name?: string | null;
  // The name of the MCP server whose tool a rule matches, when the Space can
  // still find it. The record holds the identifier only.
  server_name?: string | null;
}

// One MCP server as the Plugins view lists it: how the Space reaches it,
// who connected it, and whether a call by the reader would find it.
export interface McpServer {
  server: string;
  name: string;
  // How the Space reaches the server: over Streamable HTTP, or by launching
  // the package's executable on its own machine.
  transport?: "streamable-http" | "stdio";
  // Where the server answers, when it is an HTTP server.
  url: string | null;
  // The executable a stdio server launches, and the arguments it gives it.
  command?: string | null;
  args?: string[];
  // A stdio server's environment. The values are package data, so the view
  // never shows them.
  env?: Record<string, string>;
  // A stdio server's working directory, relative to the root below.
  cwd?: string | null;
  // Whether the working directory hangs from the package's data directory
  // rather than its root. Absent means the package root.
  data_cwd?: boolean;
  // Where the server belongs: the whole Space, or one User.
  scope: "space" | "user";
  // The User whose server it is, when its scope is one User's.
  user: string | null;
  // The account that connected it.
  by: string;
  // That account's display name, when the Space names it.
  by_name?: string;
  // The package that brought it, when one did.
  plugin?: string | null;
  connected: boolean;
  // What a call by the reader would find: a personal credential wins over the
  // Space's, so this names both when both are stored.
  credential?: "none" | "space" | "user" | "space-and-user";
  // Why a call by the reader would not connect. A connected row carries none.
  reason?: "auth_required" | "unreachable" | "failed";
}

// One package an Admin installed, and what it brought.
export interface InstalledPackage {
  plugin: string;
  name: string;
  version: string | null;
  commit: string | null;
  digest: string;
  source: string;
  enabled: boolean;
  // What one server row of the package says: the transport, and the address
  // of an HTTP server or the command of a stdio one.
  servers: {
    server: string;
    name: string;
    transport?: "streamable-http" | "stdio";
    url?: string | null;
    command?: string | null;
  }[];
  skills: { skill: string; name: string }[];
}

// One skill a library holds: the Space's or one Bot's.
export interface Skill {
  id: string;
  name: string;
  description: string;
  body: string;
  scripts: { name: string; sha256: string }[];
  // Older records and package summaries carry no file lists.
  references?: { name: string; sha256: string }[];
  assets?: { name: string; sha256: string }[];
  library: "space" | "bot";
  bot: string | null;
  plugin?: string | null;
}

// The authorized contents of one Skill. References and assets stay names only;
// the Bot runtime reads their text by name. Scripts are readable here because
// the owner reviews them before enabling the Skill.
export interface SkillDetailScript {
  name: string;
  sha256: string;
  content?: string;
}

export interface SkillDetail {
  skill: string;
  library: "space" | "bot";
  bot: string | null;
  name: string;
  description: string;
  body: string;
  scripts: SkillDetailScript[];
  references: { name: string; sha256: string }[];
  assets: { name: string; sha256: string }[];
  by: string;
  plugin: string | null;
  truncated: boolean;
}

// The write answer is deliberately only a summary. The client reads the full
// Skill again when it needs bodies, file metadata, or script contents.
export interface SkillUpdateSummary {
  skill: string;
  name: string;
  description: string;
  scripts: string[];
}

export interface McpTool {
  name: string;
  description: string | null;
}

export interface McpToolsResult {
  server: string;
  connected: boolean;
  tools: McpTool[];
  reason?: "auth_required" | "unreachable" | "failed";
  truncated?: boolean;
}

// What became of one MCP browser sign-in, as the client polls it.
export interface McpSignInState {
  sign_in: string;
  state: "pending" | "finished" | "failed";
  server: string | null;
  connected: boolean;
  reason: string | null;
}

// What `mcp_app_call` answers. A successful call carries the MCP server's
// CallToolResult as it came; a tool the server marks destructive asks the
// reader first, and a server that needs a sign-in says so instead of running
// the call. A failure is the command's own error, never a status.
export type McpAppCallResult =
  | { status: "ok"; result: unknown }
  | { status: "confirmation_required"; tool: string; description: string }
  | { status: "auth_required"; server: string };

// What `mcp_app_resource` answers: one `ui://` resource's text contents, after
// the Space read them and scrubbed any credential they carried, or the
// sign-in a protected server needs first.
export type McpAppResourceResult =
  | {
      status: "ok";
      result: { contents: Array<{ uri: string; mimeType?: string; text: string }> };
    }
  | { status: "auth_required"; server: string };

// A Bot, a Message, and the Card a tool's result carries: the generated shapes
// already hold the fields the library and Card work added.
//
// `bot_list` adds one field of its own to each Bot: `viewer_chat`, the caller's
// Chat with it or null. The Bot's own `chat` is always the owner's Chat; the
// client opens a Chat with `chat_open`, which answers the caller's own.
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
export type Group = Omit<GroupView, "deleted_bots"> & { deleted_bots?: BotTombstone[] };
// Older records and fixtures predate the routing fields. The runtime treats
// their absence as no address, while new Group Messages carry resolved ids.
export type Message = Omit<MessageView, "runs" | "mentions" | "all_bots" | "handoff"> & {
  runs?: string[];
  mentions?: string[];
  all_bots?: boolean;
  handoff?: Handoff;
};
export type Card = CardData;
// The Space's projections are generated from Rust; re-export them here.
export type { BoardView, TaskView };

export type QuestionView = WireQuestionView & { closed?: boolean };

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

// The answer to `computer_capabilities`. The Compute fields are absent from an
// older Space that predates Hosted Compute billing.
export interface ComputerCapability {
  desktops: boolean;
  limit: number;
  used: number;
  space_limit: number;
  space_used: number;
  always_on: boolean;
  /** Whether this Space runs worker-backed Hosted Computers, so Compute applies. */
  compute_supported?: boolean;
  /** The effective Hosted Compute rate in micro-USD per hour; `0` is Free. */
  compute_rate_micro_usd_per_hour?: number;
  /** Whether the Operator paused Hosted Computers deployment-wide. */
  compute_paused?: boolean;
}

// A Space that runs worker-backed Hosted Computers meters their running time.
// The answer may omit `compute_supported` while a Space predates the field, so
// the long-standing worker capability remains the fallback.
export function computerComputeSupported(
  capability: ComputerCapability | null | undefined,
): boolean {
  return capability?.compute_supported === true || capability?.desktops === true;
}

// A Group Approval is complete only for its Acting User. Every other member
// receives the bounded audience projection and can never answer it.
export type GroupApproval = Approval | (ApprovalAudienceView & { expired?: boolean });
export type GroupSendResult = WireMessageSendResult;

// The audience projection re-shapes a few kinds before a reader sees them. The
// Approval projection differs per kind: an ask keeps the bounded audience view,
// while a decision or an expiry carries only its own fields. A deleted Board
// drops its owner and groups, and a shared Bot update keeps only its picture.
// The generated union describes the recorded payload; this adapter describes
// the projected payload a reader receives for those kinds.
type ApprovalDecidedAudience = {
  approval: string;
  conversation: string;
  subagent_title?: string | null;
  thread?: string | null;
  decided: boolean | null;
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
          ? Omit<E, "data"> & { data: E["data"] | { bot: string; picture?: BotPicture | null } }
          : E;

// One recorded event, generated from the Rust `Event` envelope and the tagged
// `EventData` union: narrowing `event.kind` narrows `event.data` to that
// kind's payload (or the audience-projected payload above).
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
  cwd?: string | null;
  // The target path style bound to the card's normalized scope. An older card
  // has none and can only allow its action once.
  path_style?: PathStyle | null;
  computer?: string | null;
  acting?: string | null;
  index?: number | null;
  call?: string | null;
  decided?: boolean | null;
  // The Space-recorded offer deadline and outcome. Absent on an old Space.
  expires_at?: string | null;
  expired?: boolean;
  // The folder a grant answer covers, when the reason is a grant.
  grant_folder?: string | null;
  // The sentence Auto review gave for asking, when it raised the card.
  review_reason?: string | null;
  // The cursor of `approval.requested`.
  seq?: string;
}

// One delivery of a Vault entry to a Bot's action, as `vault_list` names it:
// when it happened and which Bot received the entry. `bot_name` is the Space's
// current name for that Bot, or null once the Bot no longer exists; a value is
// never part of it.
export interface VaultUse {
  // The record's timestamp, in its serialized form.
  at: string;
  // The Bot the entry reached.
  bot: string;
  // The Bot's current name, or null when the Bot no longer exists.
  bot_name: string | null;
}

// One Vault entry as `vault_list` names it: the metadata the record keeps, never
// the sealed value. A value is written once and never read back.
export interface VaultEntry {
  entry: string;
  kind: VaultKind;
  name: string;
  label: string;
  hint: string;
  // Which Bots may use it: all of them, or the ones the User chose.
  bots: VaultBots;
  // Whether the sealed value the record names opens. An unreadable entry stays
  // listed with its metadata, but no Bot receives it until the value is
  // replaced; the flag is the whole signal, never a value or a reason.
  readable: boolean;
  // The last delivery to a Bot, or null when no Bot has used the entry yet. A
  // Space written before this field omits it, and the client shows no line
  // rather than claiming the entry was never used.
  last_used?: VaultUse | null;
  // The User whose Vault holds it.
  owner: string;
}

// One credential request a Bot waits on, as `vault_list` and the record name it:
// the Chat its Card appears in, the words the Card reads, and what became of it.
// A read that names a Chat answers with that Chat's requests, answered ones
// included, so a Card keeps its verdict when the Chat opens again.
export interface VaultRequest {
  request: string;
  run: string;
  chat: string;
  bot: string;
  kind: VaultKind;
  name: string;
  label: string;
  // Why the Bot asks, in the User's words.
  purpose: string;
  // The entry the saved value replaces, when the name is taken.
  replace?: string | null;
  // Whether the User saved the entry the request asked for, and whether they
  // declined it. A request that still waits says false to both; a Chat's read
  // carries the answers, so the Card shows a verdict instead of the form.
  saved: boolean;
  declined: boolean;
  expires_at?: string | null;
  expired?: boolean;
  // The cursor of the request or outcome event the page last applied.
  seq?: string;
}

// The answer of `vault_list`: the caller's entries and credential requests. A
// read that names a Chat answers with that Chat's requests, answered ones
// included; a read that names none answers with the requests that still wait.
// The command builds the answer as JSON, so the shape is stated here.
export interface VaultList {
  entries: VaultEntry[];
  requests: VaultRequest[];
}

// A successful answer may race the request's expiry. `expired` writes no
// saved/declined outcome; the Record's expired event supplies the Card's state.
export type VaultSubmitResult =
  | { request: string; entry: string; run: string; status?: "saved" }
  | { request: string; run: string; status: "expired" };
export type VaultDeclineResult =
  | { request: string; run: string; status?: "declined" }
  | { request: string; run: string; status: "expired" };

export type QuestionDecisionResult =
  | { question: string; run: string; status?: "answered" | "skipped" }
  | { question: string; run: string; status: "expired" };

// The answer of `vault_update`: the entry it changed and the User whose Vault
// holds it. The entry's metadata is read back with `vault_list`, never from
// this answer.
export interface VaultUpdateResult {
  entry: string;
  user: string;
}

// The answer of `vault_replace`: the entry whose value was replaced, and the
// User whose Vault holds it. The value is write-only and no answer carries it.
export interface VaultReplaceResult {
  entry: string;
  user: string;
}

// One item that waits for the User in the attention list: a pending Approval, a
// pending credential request, or a takeover request. Each is its own entry, so a
// Chat with two of them needs two answers.
export type AttentionEntry =
  | {
      kind: "question";
      question: QuestionView;
      chat: ChatView;
      botName: string;
      detail: string;
    }
  | {
      kind: "approval";
      approval: Approval;
      chat: ChatView;
      botName: string;
      // What the approval asks for, in the record's words.
      detail: string;
    }
  | {
      kind: "credential";
      request: VaultRequest;
      chat: ChatView;
      botName: string;
      // What the request asks for, in the User's words.
      detail: string;
    }
  | {
      kind: "takeover";
      // The Run that stands aside, and the wait that says why.
      run: string;
      wait: RunWaitView;
      chat: ChatView;
      botName: string;
      // What the request needs, in the User's words.
      detail: string;
    };

export interface BotResult {
  bot: BotView;
  computer: ComputerView;
  // The caller's Chat with the Bot, or null for an allowed User who has not
  // opened one yet. The Bot's own `chat` is the owner's, never theirs.
  chat: ChatView | null;
}

// The answer of `chat_open`: the caller's Chat with a Bot, whether this command
// created it, and the account that asked. The Space builds the answer as JSON,
// so the shape is stated here.
export interface ChatOpenResult {
  chat: ChatView;
  user: string;
  created: boolean;
}

// The answer of `bot_create`: the Bot and its Computer, and the Chat the event
// named before any projection of it existed, so the Chat carries identity only.
export interface BotCreateResult {
  bot: BotView;
  computer: ComputerView;
  chat: Pick<ChatView, "id" | "owner" | "bot">;
}

// The answer a Bot's move carries: where it works now, and where it left.
export interface BotMoveResult {
  bot: BotView;
  from: ComputerView;
  to: ComputerView;
}

// One entry of a Bot's memory as `memory_list` names it. The Space builds the
// answer as JSON, so the shape is stated here. An entry the User does not read
// carries no text: it names its metadata only.
export interface MemoryEntry {
  memory: string;
  kind: MemoryKind;
  scope: MemoryScope;
  // The Chat or Group it applies in; null for an owner entry.
  scope_id: string | null;
  author: string;
  // Whether the author is the Bot.
  author_bot: boolean;
  // The Message, run, or command that wrote it.
  source: string;
  source_kind: MemorySourceKind;
  // The entry's text in UTF-8 bytes.
  size: number;
  // Whether the User reads the entry's text.
  readable: boolean;
  // Whether the User may remove the entry.
  removable: boolean;
  // The entry's text, present only when the User reads it.
  text?: string;
}

// The answer of `memory_list`: one Bot's memory, and how many bytes each kind
// holds against its limit.
export interface MemoryList {
  entries: MemoryEntry[];
  used: Record<MemoryKind, number>;
  limits: Record<MemoryKind, number>;
}

// One vendor the catalog knows, as `catalog_list` names it. The command builds
// the answer as JSON, so the shape is stated here.
export interface CatalogVendor {
  id: string;
  name: string;
  npm: string;
  // The protocol the Space speaks to it, when it can speak one.
  protocol: string | null;
  // Whether the catalog names enough to connect it without overrides.
  selectable: boolean;
  // The base address the catalog names.
  api: string | null;
  // The environment variables that hold the vendor's API key.
  env: string[];
  doc: string | null;
  // How many Models the vendor offers.
  model_count: number;
}

// A Message send names every Run its Message queued or resumed.
export type SendResult = GroupSendResult;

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

export interface ApiErrorBody {
  // The Space's stable code, or the client's name for a failure that arrived
  // without one.
  code: ErrorCode | "http_error";
  message: string;
}

// The answer the Space records for one approval.
export interface Decision {
  approval: string;
  run: string;
  status: "allowed" | "denied" | "expired";
}

// What a stop answers: the Run it ended and the end it recorded.
export interface RunStopResult {
  run: string;
  status: "cancelled";
}

// What the Chat shows while its run has not finished.
export interface RunProgress {
  status: "queued" | "running";
  position?: number;
}

// How one tool action of a Run is doing.
export type ToolStatus = "running" | "succeeded" | "failed" | "unknown";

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
  // How it ended so far.
  status: ToolStatus;
  // Why it failed, when it did.
  error: string | null;
  // The picture the action made, as the digest of its Blob; null when it made
  // none.
  image: string | null;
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
  // The plan the Run holds now, oldest entry first; empty when it wrote none or
  // cleared it.
  plan: PlanEntry[];
  // The Files the Run produced, oldest first.
  files: string[];
  // Why the Run failed, when it did.
  error: string | null;
  // The Space's whole-Run token total. The client only displays this value;
  // step and reply counters never contribute to it in the browser.
  usage: Usage | null;
  // Whether the acting User stopped the Run. A stopped Run keeps one quiet row
  // where its work showed, so the end is visible and never a silent reset.
  stopped?: boolean;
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
  | { text: string; file: boolean; card?: boolean; at?: string }
  | { error: true }
  | null;

// The `run_show` answer. The Space starts from the projection's RunView and
// adds a queued run's position; a very large run is bounded, so its actions
// keep a summary and `truncated` is set.
export interface RunView {
  id: string;
  chat: string;
  bot: string;
  acting: string;
  command: string;
  message: string;
  status: RunStatus;
  // Quiet Watcher checks stay out of Chat state and the roster.
  quiet: boolean;
  // The Subagent this Run works for, when it is a Subagent Run.
  subagent?: string | null;
  seq: string;
  // The run's place in its Bot's queue; only a queued run has one.
  position?: number;
  // The approval a waiting run stops for.
  approval?: string | null;
  question?: string | null;
  // The directory the run works in, when it named one.
  cwd?: string | null;
  // The write folder allowed for the next action, when an answered grant set one.
  once_grant?: string | null;
  reply: string | null;
  error: string | null;
  usage: Usage | null;
  // The last record event that changed this Run's authoritative Usage total.
  usage_seq: string;
  // The steps the run recorded, in order, so a reopened Chat shows what the
  // run already did.
  steps?: StepView[];
  // The actions the run recorded, in order.
  actions?: RunActionView[];
  // The plan the run holds now, oldest entry first; empty when it wrote none or
  // cleared it.
  plan: PlanEntry[];
  // Whether the answer was bounded; a bounded answer's actions may lack an
  // output or arguments.
  truncated?: boolean;
}

// One action of a run, as the Space answers run_show. A bounded answer keeps
// only the summary of an action, so its arguments and counters may be absent.
export type RunActionView = Omit<ActionView, "output" | "arguments" | "omitted_bytes"> & {
  output?: string | null;
  arguments?: unknown;
  omitted_bytes?: number;
};

// The HTTP bodies of the push endpoints. They are not the command surface: the
// Space declares them beside the routes in `server.rs`, as private structs the
// client never shares, so the client states them here.
export interface PushStatus {
  // The public VAPID key, and the Space's current mute.
  key: string;
  space_muted: boolean;
}

// The current User's notification mute projection. The Space builds this
// command answer as JSON, so its shape lives beside the other client types.
export interface NotificationList {
  mutes: { scope: NotificationScope; muted: boolean }[];
}

// One browser subscription's address and encryption keys.
export interface PushSubscriptionBody {
  endpoint: string;
  keys: { p256dh: string; auth: string };
}
