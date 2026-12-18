// A Space that answers every command from memory and records what it was asked.
// Tests import `space` to set up and read what happened, and hand
// `FakeCommands` to the client in place of its WebSocket.
import { vi } from "vitest";
import type {
  Account,
  ActionStatus,
  Approval,
  ApprovalMode,
  AttentionItem,
  BoardLibraryResult,
  BoardTaskOutcome,
  BoardView,
  Bot,
  BotAccess,
  BotListEntry,
  BotView,
  CanvasView,
  Card,
  Chat,
  ChatListEntry,
  ChatStatus,
  CommandArgs,
  CommandCall,
  CommandCallTuple,
  CommandName,
  CommandOptions,
  CommandResultMap,
  Computer,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  DigestSnapshotResult,
  DirectoryEntryView,
  EffectiveReviewModel,
  EventKind,
  FileSummary,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  IndexEntryView,
  InFlightMode,
  InstalledPackage,
  LibraryPinKey,
  LibraryPinKind,
  LocalExecutionPolicy,
  McpAppCallResult,
  McpAppResourceResult,
  McpServer,
  McpTool,
  MemoryEntry,
  MemoryKind,
  MemoryList,
  MemoryScope,
  Message,
  Model,
  ModelView,
  NotificationList,
  NotificationScope,
  OutgoingDraftValues,
  PackageBrowseView,
  PackageIndexView,
  PackageView,
  PageAccess,
  PageCardReference,
  PageLibraryView,
  PageSummary,
  PageView,
  PlanEntry,
  Provider,
  ProviderView,
  QuestionDecision,
  QuestionView,
  RecordEvent,
  Rule,
  RunItemDetail,
  RunItemDetailResult,
  RunListItem,
  RunListResult,
  RunStatus,
  RunTraceResult,
  RunView,
  RunWait,
  SearchResults,
  Session,
  Skill,
  SkillDetail,
  SkillUpdateInput,
  SpaceInvitation,
  SshProbeResult,
  StandingWorkFireView,
  StandingWorkView,
  SubscriptionHandlers,
  TaskView,
  ThinkingLevel,
  ThreadSummary,
  UrlInstallRequest,
  UrlPluginInput,
  UrlPreviewRequest,
  UrlPreviewView,
  Usage,
  UsagePeriod,
  User,
} from "@/shared/api";
import { compareBotIds } from "@/shared/lib/domain/botOrder";
import { compareSeq } from "@/shared/lib/seq";
import { boardTaskCommand, resetBoardTask } from "./fakeSpace/boards";
import { groupCommand, resetGroups } from "./fakeSpace/groups";
import { providerCommand, providerState, resetProviders } from "./fakeSpace/providers";
import {
  resetStandingWork,
  standingWorkHistory,
  standingWorkList,
  standingWorkRemove,
  standingWorkRun,
  standingWorkState,
  standingWorkUpdate,
} from "./fakeSpace/standingWork";
import { createVaultDomain, emptyVaultState, resetVault } from "./fakeSpace/vault";

type DesktopCapability = {
  desktops: boolean;
  limit: number;
  used: number;
  space_limit: number;
  space_used: number;
  always_on: boolean;
  compute_supported?: boolean;
  compute_rate_micro_usd_per_hour?: number;
  compute_paused?: boolean;
};

type AdminComputer = {
  id: string;
  owner: string;
  owner_name: string;
  name: string;
  space: boolean;
  online: boolean;
  screen: boolean;
  asleep: boolean;
  starting: boolean;
  restoring?: boolean;
  bots: { id: string; name: string }[];
};

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

// The Users the Space lists, in the order they joined: the Owner, an Admin, and
// a Member. A test may replace the list to decide what the People section shows.
const adminUser: User = { id: "u2", display_name: "Grace", role: "admin", authenticator: false };
const memberUser: User = { id: "u3", display_name: "Linus", role: "member", authenticator: false };
function defaultUsers(): User[] {
  return [
    {
      id: account.id,
      display_name: account.display_name,
      role: account.role,
      authenticator: false,
    },
    adminUser,
    memberUser,
  ];
}

// One invitation, as the Space makes it. The dates come from local calendar
// fields, so a test reads the same day in any timezone.
function invitationFor(seq: number, label = ""): SpaceInvitation {
  return {
    id: `inv${seq}`,
    label,
    created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
    expires_at: new Date(2026, 0, 8, 12).getTime() * 1_000,
    status: "pending",
    max_uses: 0,
    use_count: 0,
    kind: "link",
  };
}

// The password every account of the fake Space signs in with, and the one a
// password change must name as the current password.
export const PASSWORD = "correct horse battery";

// The one code every Authenticator in the fake Space shows. A test changes the
// directory or refuses a command to exercise any other outcome.
export const TOTP_CODE = "123456";
const TOTP_SECRET = "JBSWY3DPEHPK3PXP";

// When the fake Space's sessions signed in and last used it, in microseconds
// since the epoch. The rows stay fixed, so a page shows the same times on every
// run of a test.
export const SESSION_SIGNED_IN = Date.UTC(2026, 0, 1, 9, 0, 0) * 1_000;
export const SESSION_LAST_SEEN = Date.UTC(2026, 0, 1, 9, 30, 0) * 1_000;

// The clients signed in as the fake Space's account: the browser the test reads
// through, and a CLI. The caller's own session is marked by `space.sessionId`,
// so a test may replace the list and still see which row is current.
function defaultSessions(): Session[] {
  return [
    {
      id: "s2",
      kind: "browser",
      name: "Firefox",
      createdAt: SESSION_SIGNED_IN,
      lastSeen: SESSION_LAST_SEEN,
      current: true,
    },
    {
      id: "s1",
      kind: "cli",
      name: "laptop",
      createdAt: SESSION_SIGNED_IN,
      lastSeen: SESSION_LAST_SEEN,
      current: false,
    },
  ];
}

// The bytes each kind of memory one Bot may hold, as the Space counts them. A
// test may choose the entries, and the room a kind uses follows from them.
const MEMORY_LIMITS: Record<MemoryKind, number> = { rule: 4 * 1024, note: 16 * 1024 };

export function usageOf(overrides: Partial<Usage> = {}): Usage {
  return {
    uncached_input: 0,
    cache_read: 0,
    cache_write: 0,
    output: 0,
    reasoning: 0,
    ...overrides,
  };
}

export function botUsageOf(overrides: Partial<Bot["usage"]> = {}): Bot["usage"] {
  return {
    total: usageOf(),
    last_7_days: usageOf(),
    last_30_days: usageOf(),
    since: null,
    ...overrides,
  };
}

export function runListItem(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: chat.id,
    bot: bot.id,
    message: "m1",
    origin: "user",
    status: "succeeded",
    started_at: "2026-01-01T00:00:00.000Z",
    finished_at: "2026-01-01T00:00:01.000Z",
    duration_ms: 1_000,
    action_count: 1,
    has_reasoning: false,
    has_details: true,
    total_tokens: 10,
    ...overrides,
  };
}

export function runTraceResult(
  run: RunListItem,
  overrides: Partial<RunTraceResult> = {},
): RunTraceResult {
  return {
    run,
    steps: [],
    has_earlier: false,
    has_later: false,
    ...overrides,
  };
}

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  instructions: null,
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
  read_grants: [],
  computer_access: {},
  // The Space holds these as absent until a Bot names one, and a test may give
  // the Bot either.
  thinking: null as ThinkingLevel | null,
  model: null as string | null,
  response_mode: "mentions",
  usage: botUsageOf(),
  // The MCP servers and skills the Bot uses, when the Space lists them.
  mcps: ["s1"],
  skills: ["k1"],
};
const otherBot: Bot = {
  id: "b2",
  owner: "u1",
  name: "Quill",
  instructions: null,
  computer: "p1",
  chat: "h2",
  created: "2026-01-01T00:00:01.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  mcps: [] as string[],
  skills: [] as string[],
};
const thirdBot: Bot = {
  id: "b3",
  owner: "u1",
  name: "Sage",
  instructions: null,
  computer: "p1",
  chat: "h3",
  created: "2026-01-01T00:00:02.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  mcps: [] as string[],
  skills: [] as string[],
};
// A Bot another User owns, shared with the caller by name. A test lists it in
// `space.extraBots` to read the roster and the panel as a User who may use a
// Bot it does not own. Opening it makes the caller's own Chat with it.
const sharedBot: Bot = {
  id: "b4",
  owner: "u2",
  name: "Aria",
  instructions: null,
  computer: "p1",
  chat: "h4",
  created: "2026-01-01T00:00:03.000Z",
  access: { kind: "named", users: ["u1"] },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  mcps: [],
  skills: [],
};
const computer: Computer & { sandboxed: boolean | null } = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/w",
  // Its name for its owner, which is what the client shows beside its kind.
  name: "Workstation",
  sharing: "shared" as Computer["sharing"],
  space: false,
  // A Local Computer declares no screen; the fake Space's Hosted Computer
  // below does, because the panel's screen and takeover tests open it.
  screen: false,
  supports_local_viewing: false,
  supports_local_control: false,
  app_control: false,
  permissions: [] as Computer["permissions"],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix" as const,
  // The daemon fences this machine's commands, and it has said so. A test may
  // take the word away, or leave the Computer yet to give it.
  sandboxed: true as boolean | null,
};
// Another paired Local Computer, which is where a Bot may move.
const otherComputer: Computer & { sandboxed: boolean | null } = {
  id: "p9",
  owner: "u1",
  kind: "local",
  online: false,
  workspace: "/other",
  name: "Laptop",
  sharing: "shared" as Computer["sharing"],
  space: false,
  screen: false,
  supports_local_viewing: false,
  supports_local_control: false,
  app_control: false,
  permissions: [] as Computer["permissions"],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix" as const,
  sandboxed: true as boolean | null,
};
// The Computer the Space runs itself, which every User gets when they first
// create a Bot. A Hosted Computer's sharing may change.
const hostedComputer: Computer & { sandboxed: boolean | null } = {
  id: "p5",
  owner: "u1",
  kind: "hosted",
  online: true,
  workspace: "/hosted",
  name: "Space Computer",
  sharing: "shared" as Computer["sharing"],
  space: true,
  // The screen panel's tests need a Computer the Chat offers a screen for.
  screen: true,
  supports_local_viewing: false,
  supports_local_control: false,
  app_control: false,
  permissions: [] as Computer["permissions"],
  asleep: false,
  starting: false,
  supports_grants: false,
  supports_full_access: false,
  supports_cwd: false,
  path_style: "posix" as const,
  sandboxed: true,
};
// A fresh Chat carries only what its creation events name: a test that wants
// the Space to project a state sets `space.statuses` and `space.activeRuns`,
// and one that wants the page to read the record leaves them away.
const chat = { id: "h1", owner: "u1", bot: "b1" } as unknown as Chat;
const otherChat = { id: "h2", owner: "u1", bot: "b2" } as unknown as Chat;
const thirdChat = { id: "h3", owner: "u1", bot: "b3" } as unknown as Chat;
const computers: Computer[] = [computer, otherComputer, hostedComputer];

// The MCP servers the fake Space lists: one the Admin connected for the Space,
// and one a package brought which nobody connected yet.
const searchServer: McpServer = {
  server: "s1",
  name: "Search",
  url: "https://mcp.example.com/search",
  scope: "space",
  user: null,
  by: account.id,
  by_name: account.display_name,
  connected: true,
  credential: "space",
};
const reportServer: McpServer = {
  server: "s2",
  name: "Reports",
  url: "https://mcp.example.com/reports",
  scope: "space",
  user: null,
  by: account.id,
  by_name: account.display_name,
  plugin: "g1",
  connected: false,
  credential: "none",
  reason: "auth_required",
};
// The stdio server the same package brought: the Space launches its command on
// its own machine, so it has no address. It is connected when the sandbox,
// package, and command are launchable, not because a process is running.
export const stdioServer: McpServer = {
  server: "s3",
  name: "Local",
  transport: "stdio",
  url: null,
  command: "./bin/reporter",
  args: ["--data", "${PLUGIN_DATA}"],
  env: { REPORT_MODE: "weekly" },
  // The record keeps the working directory relative to its root; this one
  // hangs from the package's data directory.
  cwd: "work",
  data_cwd: true,
  scope: "space",
  user: null,
  by: account.id,
  by_name: account.display_name,
  plugin: "g1",
  connected: true,
  credential: "space",
};
// The package the Admin installed, and the Space skill it brought.
const installedPackage: InstalledPackage = {
  plugin: "g1",
  name: "reports",
  version: "1.2.0",
  commit: "0123456789abcdef",
  digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000",
  source: "https://github.com/example/reports",
  enabled: true,
  servers: [
    {
      server: reportServer.server,
      name: reportServer.name,
      transport: "streamable-http",
      url: reportServer.url,
    },
    {
      server: stdioServer.server,
      name: stdioServer.name,
      transport: "stdio",
      command: stdioServer.command,
    },
  ],
  skills: [{ skill: "k1", name: "Weekly report" }],
};
// The page `plugin_detail` answers with for one installed package. The package
// list carries the facts the list needs; the page adds what the package
// declares and what the install reported.
function packageView(plugin: InstalledPackage): PackageView {
  return {
    plugin: plugin.plugin,
    enabled: plugin.enabled,
    name: plugin.name,
    version: plugin.version,
    description: null,
    author: null,
    homepage: null,
    digest: plugin.digest,
    commit: plugin.commit,
    source: plugin.source,
    engines: null,
    compatible: true,
    icon: null,
    preview: null,
    servers: plugin.servers.map((server) => ({
      server: server.server,
      name: server.name,
      transport: server.transport ?? "streamable-http",
      url: server.url ?? null,
      command: server.command ?? null,
    })),
    skills: plugin.skills.map((skill) => ({
      skill: skill.skill,
      name: skill.name,
      description: "",
    })),
    skipped: space.packageSkips[plugin.name] ?? [],
  };
}

// The index base URLs the fake Space's operator configured: one that answered,
// and one the Space could not read. A test names its own when it replaces the
// browse view.
export const readyIndex = "https://index.example.com";
export const unavailableIndex = "https://mirror.example.com";

// One configured index, as `plugin_browse` states it. A test names the package
// index it means, and the error an unavailable one reported.
export function indexState(overrides: Partial<PackageIndexView> = {}): PackageIndexView {
  return {
    url: readyIndex,
    state: "ready",
    error: null,
    fetched_at: "2026-01-01T00:00:00.000Z",
    trusted: false,
    ...overrides,
  };
}

// One package an index offers, with the fields a test does not name left empty:
// the ready index's first package when the test names nothing.
export function indexEntry(overrides: Partial<IndexEntryView> = {}): IndexEntryView {
  return {
    index: 0,
    name: "package",
    version: null,
    description: null,
    category: null,
    keywords: [],
    installed: false,
    icon: null,
    installed_version: null,
    update_available: false,
    ...overrides,
  };
}

// One browse answer: the indexes the Space read, every package they offered,
// and whether the answer left packages out.
export function browseView(
  indexes: PackageIndexView[],
  packages: IndexEntryView[],
  truncated = false,
): PackageBrowseView {
  return {
    indexes,
    packages,
    truncated,
    public_directory_kind: null,
    allow_custom_mcp_urls: true,
  };
}

// One public directory entry, with the verified-domain fields a test does not
// name left on the integrations.sh shape.
export function directoryEntry(overrides: Partial<DirectoryEntryView> = {}): DirectoryEntryView {
  return {
    name: "drawio",
    version: "1.0.0",
    description: "Create and edit diagrams.",
    homepage: "https://www.drawio.example/",
    mcp_url: "https://mcp.drawio.example/mcp",
    headers: {},
    auth_required: false,
    first_party: true,
    official: true,
    ...overrides,
  };
}

// The page `plugin_preview_url` answers with for one URL: the synthesized
// package and the exact inputs the install sends back. A test replaces the
// fields that matter to it.
export function urlPluginPreview(
  overrides: Omit<Partial<UrlPreviewView>, "plugin" | "package"> & {
    plugin?: Partial<UrlPluginInput>;
    package?: Partial<PackageView>;
  } = {},
): UrlPreviewView {
  const { plugin: pluginOverrides, package: packageOverrides, ...rest } = overrides;
  const url = pluginOverrides?.url ?? "https://mcp.example.com/mcp";
  const name = pluginOverrides?.name ?? "drawio";
  const plugin: UrlPluginInput = {
    url,
    name,
    version: "1.0.0",
    description: "Create and edit diagrams.",
    homepage: "https://www.drawio.example/",
    headers: {},
    auth_required: false,
    icon: null,
    from_public_directory: false,
    ...pluginOverrides,
  };
  const page = indexPreview(
    indexEntry({ name, version: plugin.version ?? null, description: plugin.description ?? null }),
    {
      source: url,
      description: plugin.description ?? null,
      homepage: plugin.homepage ?? null,
      icon: plugin.icon ?? null,
      servers: [
        {
          server: null,
          name: `${name}-mcp`,
          transport: "streamable-http",
          url,
          command: null,
        },
      ],
      skills: [],
      skipped: [],
      ...packageOverrides,
    },
  );
  return {
    package: page,
    plugin,
    tools: [
      { name: "create_diagram", description: "Create a diagram" },
      { name: "export", description: "Export a diagram" },
    ],
    tool_count: 2,
    resource_name: null,
    resource_documentation: null,
    ...rest,
  };
}

// The page `plugin_preview_index` answers with for one browse entry: the
// package as the index would install it, before the Space holds it. A test
// replaces the fields that matter to it.
export function indexPreview(
  entry: IndexEntryView,
  overrides: Partial<PackageView> = {},
): PackageView {
  const publicServer = entry.name === "context7";
  return {
    plugin: null,
    enabled: null,
    name: entry.name,
    version: entry.version,
    description: entry.description,
    author: "Acme",
    homepage: null,
    digest: `sha256:${"3".repeat(64)}`,
    commit: null,
    source: `${readyIndex}/${entry.name}`,
    engines: null,
    compatible: true,
    icon: null,
    preview: null,
    servers: [
      {
        server: null,
        name: publicServer ? "Context7" : "Reports",
        transport: "streamable-http",
        url: publicServer ? "https://mcp.context7.com/mcp" : "https://mcp.example.com/reports",
        command: null,
      },
    ],
    skills: publicServer
      ? []
      : [
          {
            skill: null,
            name: "Weekly report",
            description: "Writes the week's report.",
          },
        ],
    skipped: ["mcp.json: the server `old` is skipped because it configures a `token` header"],
    ...overrides,
  };
}

// The Browse tab's default answer: one index that answered with three packages
// in two categories, and one the Space could not read. A test may replace
// `space.browse` with its own view.
export function defaultBrowse(): PackageBrowseView {
  return browseView(
    [
      indexState({
        url: "builtin://official",
        fetched_at: "2026-01-01T00:00:00.000Z",
      }),
      indexState(),
      indexState({
        url: unavailableIndex,
        state: "unavailable",
        error: "the index answered 502",
        fetched_at: null,
      }),
    ],
    [
      indexEntry({
        name: "context7",
        version: "1.0.0",
        description: "Looks up current library documentation.",
        category: "Tools",
        keywords: ["documentation", "library"],
        icon: "data:image/png;base64,iVBORw0KGgo=",
      }),
      indexEntry({
        name: "github",
        version: "1.0.0",
        description: "Works with GitHub issues and pull requests.",
        category: "Developer tools",
        keywords: ["issues", "pull requests"],
        icon: "data:image/png;base64,iVBORw0KGgo=",
      }),
      indexEntry({
        index: 1,
        name: "reports",
        version: "1.3.0",
        description: "Writes the weekly report.",
        category: "Writing",
        keywords: ["report", "weekly"],
        installed: true,
        installed_version: "1.2.0",
        update_available: true,
      }),
      indexEntry({
        index: 1,
        name: "search",
        version: "0.4.1",
        description: "Searches the web.",
        category: "Tools",
        keywords: ["search"],
      }),
      indexEntry({ index: 1, name: "notes", category: "Writing" }),
    ],
  );
}

// The index entry a browse answer offers, by the base URL of the index that
// offered it and the name it gave the package.
function browseEntry(index: string, name: string): IndexEntryView | undefined {
  return space.browse.packages.find(
    (known) => space.browse.indexes[known.index]?.url === index && known.name === name,
  );
}

// The page `plugin_preview_index` answers with for one entry, unless a test
// named its own page for it. Its source names the index the entry came from,
// the address the install would record.
function previewFor(entry: IndexEntryView, index: string): PackageView {
  return (
    space.indexPreviews[`${index} ${entry.name}`] ??
    indexPreview(entry, { source: `${index}/${entry.name}` })
  );
}

function nextSkillId(): string {
  const taken = new Set(space.skills.map((skill) => skill.id));
  let index = 1;
  while (taken.has(`k${index}`)) index += 1;
  return `k${index}`;
}

type DeclaredServer = PackageView["servers"][number] & {
  args?: string[];
  cwd?: string | null;
  data_cwd?: boolean;
  env?: Record<string, string>;
};

function sameStrings(left: readonly string[] | undefined, right: readonly string[] | undefined) {
  const a = left ?? [];
  const b = right ?? [];
  return a.length === b.length && a.every((value, index) => value === b[index]);
}

function sameEnvironment(
  left: Record<string, string> | undefined,
  right: Record<string, string> | undefined,
) {
  const a = left ?? {};
  const b = right ?? {};
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => a[key] === b[key]);
}

function sameHeaders(left: Record<string, string>, right: Record<string, string>) {
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every((key) => left[key] === right[key]);
}

function sameServerIdentity(existing: McpServer, declared: DeclaredServer): boolean {
  if (existing.name !== declared.name) return false;
  if (existing.transport === "stdio" || declared.transport === "stdio") {
    return (
      existing.transport === "stdio" &&
      declared.transport === "stdio" &&
      existing.command === declared.command &&
      sameStrings(existing.args, declared.args) &&
      (existing.cwd ?? null) === (declared.cwd ?? null) &&
      (existing.data_cwd ?? false) === (declared.data_cwd ?? false) &&
      sameEnvironment(existing.env, declared.env)
    );
  }
  return existing.url === declared.url;
}

// The package and the MCP/Skill rows an install records. Updates reuse the
// identifiers a package already holds, so Bot bindings and credentials remain
// meaningful while its declared contents change.
function installPreview(
  entry: IndexEntryView,
  preview: PackageView,
  source: string,
  origin: string,
): InstalledPackage {
  const previous = space.packages.find((known) => known.name === entry.name);
  const sameSource = previous !== undefined && space.packageOrigins[previous.plugin] === origin;
  const plugin = previous?.plugin ?? `g${space.packages.length + 1}`;
  const serverRows: McpServer[] = preview.servers.map((declared) => {
    const old = sameSource
      ? previous.servers.find((known) => known.name === declared.name)
      : undefined;
    const candidate = old ? space.servers.find((known) => known.server === old.server) : undefined;
    const existing =
      candidate && sameServerIdentity(candidate, declared as DeclaredServer)
        ? candidate
        : undefined;
    const server = existing?.server ?? nextServerId();
    const state = existing
      ? { connected: existing.connected, reason: existing.reason }
      : (space.indexServerStates[`${entry.index} ${entry.name} ${declared.name}`] ?? {
          connected: entry.name === "context7",
          reason: entry.name === "context7" ? undefined : ("auth_required" as const),
        });
    return {
      ...existing,
      server,
      name: declared.name,
      transport: declared.transport as McpServer["transport"],
      url: declared.url,
      command: declared.command,
      args: (declared as DeclaredServer).args ?? existing?.args ?? [],
      cwd: (declared as DeclaredServer).cwd ?? existing?.cwd ?? null,
      data_cwd: (declared as DeclaredServer).data_cwd ?? existing?.data_cwd ?? false,
      env: (declared as DeclaredServer).env ?? existing?.env ?? {},
      scope: existing?.scope ?? "space",
      user: existing?.user ?? null,
      by: existing?.by ?? account.id,
      by_name: existing?.by_name ?? account.display_name,
      plugin,
      connected: state.connected,
      credential: existing?.credential ?? (state.connected ? "space" : "none"),
      ...(state.connected ? {} : { reason: state.reason ?? ("auth_required" as const) }),
    };
  });
  const skillRows: Skill[] = preview.skills.map((declared) => {
    const old = sameSource
      ? previous.skills.find((known) => known.name === declared.name)
      : undefined;
    const existing = old ? space.skills.find((known) => known.id === old.skill) : undefined;
    const id = existing?.id ?? nextSkillId();
    return {
      ...existing,
      id,
      name: declared.name,
      description: declared.description,
      body: existing?.body ?? "",
      scripts: existing?.scripts ?? [],
      references: existing?.references ?? [],
      assets: existing?.assets ?? [],
      library: existing?.library ?? "space",
      bot: existing?.bot ?? null,
      plugin,
    };
  });
  const keptServerIds = new Set(serverRows.map((server) => server.server));
  const keptSkillIds = new Set(skillRows.map((skill) => skill.id));
  const removedServerIds = new Set(
    (previous?.servers ?? [])
      .map((server) => server.server)
      .filter((server) => !keptServerIds.has(server)),
  );
  const removedSkillIds = new Set(
    (previous?.skills ?? [])
      .map((skill) => skill.skill)
      .filter((skill) => !keptSkillIds.has(skill)),
  );
  for (const known of [space.bot, space.otherBot, space.thirdBot, space.sharedBot]) {
    known.mcps = (known.mcps ?? []).filter((server) => !removedServerIds.has(server));
    known.skills = (known.skills ?? []).filter((skill) => !removedSkillIds.has(skill));
  }
  space.servers = [
    ...space.servers.filter(
      (server) => previous === undefined || server.plugin !== previous.plugin,
    ),
    ...serverRows,
  ];
  space.skills = [
    ...space.skills.filter((skill) => previous === undefined || skill.plugin !== previous.plugin),
    ...skillRows,
  ];
  const installed: InstalledPackage = {
    plugin,
    name: entry.name,
    version: preview.version ?? entry.version,
    commit: preview.commit,
    digest: preview.digest,
    source,
    enabled: previous?.enabled ?? true,
    servers: serverRows.map((server) => ({
      server: server.server,
      name: server.name,
      transport: server.transport,
      url: server.url,
      command: server.command,
    })),
    skills: skillRows.map((skill) => ({ skill: skill.id, name: skill.name })),
  };
  space.packages = [...space.packages.filter((known) => known.name !== entry.name), installed];
  space.packageOrigins[plugin] = origin;
  return installed;
}

const spaceSkill: Skill = {
  id: "k1",
  name: "Weekly report",
  description: "Writes the week's report from the record.",
  body: "Write the week's report.",
  scripts: [{ name: "report.py", sha256: "sha256:report" }],
  references: [{ name: "schema.json", sha256: "sha256:schema" }],
  assets: [{ name: "template.md", sha256: "sha256:template" }],
  library: "space",
  bot: null,
  plugin: installedPackage.plugin,
};

// The Bot that owns a Chat, like the Space answers bot_show.
function botFor(id: string): Bot {
  const created = made[id];
  if (created) return created;
  if (id === otherBot.id) return otherBot;
  if (id === thirdBot.id) return thirdBot;
  if (id === sharedBot.id) return sharedBot;
  return bot;
}

// The Computer a Bot works on, like the Space answers bot_show.
function computerFor(id: string): Computer {
  return computers.find((known) => known.id === id) ?? computer;
}

// Who may use a Bot besides its owner, exactly as the Space decides it.
function canUseBot(known: Bot): boolean {
  if (known.owner === account.id) return true;
  if (known.access.kind === "everyone") return true;
  if (known.access.kind === "named") return known.access.users.includes(account.id);
  return false;
}

// The Bots this account owns, in the same set bot_list reads.
function ownedBots(): Bot[] {
  const known = [...space.chats.map((chat) => botFor(chat.bot)), ...space.extraBots].filter(
    (bot) => bot.owner === account.id,
  );
  return [...new Map(known.map((bot) => [bot.id, bot])).values()];
}

// The Space resolves the pointer only while it names an owned Bot; otherwise
// the first owned Bot in the client's identifier order is Primary.
function primaryBotId(): string | null {
  const owned = ownedBots();
  if (space.primaryBot !== null && owned.some((bot) => bot.id === space.primaryBot)) {
    return space.primaryBot;
  }
  return owned.reduce<string | null>(
    (first, bot) => (first === null || compareBotIds(bot.id, first) < 0 ? bot.id : first),
    null,
  );
}

// One Bot as the caller sees it: a Bot the caller does not own keeps its name,
// access, Model, and Computer kind, but not the owner's machine configuration.
// `viewer_chat` is the caller's own Chat with it, or null.
function botView(known: Bot): BotListEntry {
  return {
    ...known,
    response_mode: known.response_mode ?? "mentions",
    usage: {
      cache_savings_micro_usd: 0,
      last_7_days_cost_micro_usd: 0,
      last_30_days_cost_micro_usd: 0,
      total_cost_micro_usd: 0,
      ...known.usage,
    },
  };
}

// The single folder name a new Bot locks inside its Computer's Workspace: its
// own readable name, with characters a folder cannot hold folded to one dash.
function derivedWorkspaceDir(name: string): string {
  const stem = name
    .trim()
    .replace(/[^\p{L}\p{N}_-]+/gu, "-")
    .replace(/^[-.]+|[-.]+$/g, "");
  return stem === "" ? "bot" : stem;
}

function viewerBot(known: Bot): BotListEntry {
  const own = space.chats.find(
    (entry) => entry.bot === known.id && entry.owner === space.account.id,
  );
  return {
    ...botView(known),
    // A Bot's owner sees the folder it locks; anyone else reads no path.
    ...(known.owner === space.account.id ? {} : { workspace_dir: undefined }),
    // A Bot's owner sees its access; anyone else reads the mask BotList applies.
    ...(known.owner === space.account.id ? {} : { grants: [], full_access: false }),
    viewer_chat: known.owner === space.account.id ? known.chat : (own?.id ?? null),
    primary: known.owner === space.account.id && known.id === primaryBotId(),
  };
}

// The Bots a test created, which bot_list and bot_show answer like the Space's.
const made: Record<string, Bot> = {};
let madeBots = 0;
let initialBots = 0;

// Provider setup gives a User without a conversation the same initial Neha Bot
// the Space creates. The events let the browser exercise its first-open path.
function ensureInitialBot() {
  if (
    !space.welcomeBot ||
    space.primaryBotInitialized ||
    primaryBotId() !== null ||
    !space.models.some((model) => model.is_default)
  ) {
    return;
  }
  initialBots += 1;
  const id = `b-initial-${initialBots}`;
  const chatId = `h-initial-${initialBots}`;
  const created: Bot = {
    id,
    owner: account.id,
    name: "Neha",
    computer: hostedComputer.id,
    chat: chatId,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    manage_bots: true,
    full_access: false,
    grants: [],
    read_grants: [],
    computer_access: {},
    picture: null,
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
  made[id] = created;
  space.primaryBotInitialized = true;
  space.chats = [...space.chats, { id: chatId, owner: account.id, bot: id } as unknown as Chat];
  space.primaryBot = id;
  emit("neha.bot.created", {
    bot: id,
    owner: account.id,
    name: created.name,
    computer: created.computer,
    chat: chatId,
    picture: null,
  });
  emit("neha.chat.created", { chat: chatId, owner: account.id, bot: id });
  emit("neha.user.primary_bot_set", { user: account.id, bot: id });
}

// One Chat as the Space projects it: its own state, and the Run it follows.
function project(known: Chat): ChatListEntry {
  const status = space.statuses[known.id];
  const active = space.activeRuns[known.id];
  const plan = active == null ? undefined : space.runs[active]?.plan;
  const waiting = active == null ? undefined : space.waiting[active];
  const bot = botFor(known.bot);
  const messages = known.id === space.chat.id ? space.messages : space.otherMessages;
  const latest = messages.at(-1);
  return {
    ...known,
    bot_name: bot.name,
    bot_picture: bot.picture ?? null,
    bot_usable: canUseBot(bot),
    ...(latest === undefined
      ? {}
      : {
          last_message_preview: {
            text: latest.text,
            file: latest.file !== null,
            card: latest.card != null,
            at: latest.at,
          },
        }),
    ...(status === undefined ? {} : { status }),
    ...(active === undefined ? {} : { active_run: active }),
    ...(waiting === undefined ? {} : { waiting }),
    ...(plan === undefined || plan.length === 0
      ? {}
      : {
          plan: {
            done: plan.filter((entry) => entry.state === "done").length,
            total: plan.length,
          },
        }),
  };
}

function providerEntry(known: Provider): ProviderView {
  return { ...known, scope: known.scope ?? "space", enabled: known.enabled ?? true };
}

function modelEntry(known: Model): ModelView {
  return { ...known, scope: known.scope ?? "space" };
}

// Keeps the Thread list answer in step with a Message the fake Space accepted.
// Tests that need a particular projection still set `space.groupThreads`
// directly; ordinary sends exercise the same root/reply bookkeeping as a Space.
function recordGroupThread(group: { id: string }, message: Message): void {
  const rootId = message.thread_id ?? message.id;
  const root = space.groupMessages.find((known) => known.id === rootId);
  if (!root) return;
  const threadMessages = space.groupMessages.filter(
    (known) => known.id === rootId || known.thread_id === rootId,
  );
  const latestMessage = threadMessages.at(-1);
  const latest =
    latestMessage && latestMessage.id !== rootId
      ? {
          author: latestMessage.author,
          preview: latestMessage.text.split("\n")[0] ?? "",
          card: latestMessage.card?.kind ?? null,
          file: latestMessage.file,
          at: latestMessage.at,
          seq: latestMessage.seq,
        }
      : null;
  const participants = threadMessages
    .map((known) => known.author)
    .filter(
      (author, index, all) =>
        all.findIndex((known) => known.kind === author.kind && known.id === author.id) === index,
    );
  const existing = space.groupThreads.find((summary) => summary.thread.id === rootId);
  const summary: ThreadSummary = {
    thread: {
      id: rootId,
      chat: group.id,
      author: root.author,
      preview: root.text.split("\n")[0] ?? "",
      card: root.card?.kind ?? null,
      file: root.file,
      created: root.at,
      created_seq: root.seq,
      reply_count: Math.max(threadMessages.length - 1, 0),
      latest,
      participants,
      last_activity: latestMessage?.at ?? root.at,
      last_activity_seq: latestMessage?.seq ?? root.seq,
    },
    status: existing?.status ?? "idle",
  };
  space.groupThreads = [
    summary,
    ...space.groupThreads.filter((known) => known.thread.id !== rootId),
  ];
}

function readsGroup(group: Group): boolean {
  return (
    group.everyone !== undefined ||
    group.members.some((member) => member.member.kind === "user" && member.member.id === account.id)
  );
}

// One Board's role for the caller, using the same Read/Post/Manage order the
// Space's Grants use. The Board Owner holds Manage implicitly.
function boardRole(board: BoardView): GroupRole | null {
  if (board.owner === account.id) return "manage";
  const member = board.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  return member?.role ?? board.everyone ?? null;
}

function boardFor(id: string): BoardView | undefined {
  return space.boards.find((known) => known.board === id);
}

function groupRole(group: Group): GroupRole | null {
  if (group.owner === account.id) return "manage";
  const member = group.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  return member?.role ?? group.everyone ?? null;
}

// How many requests wait for the caller in the fake Space, for the digest
// snapshot. It follows the same pending rules `attention_list` applies.
function fakeWaitingCount(): number {
  let count = 0;
  for (const question of space.questions) {
    if (!question.decision && !question.expired && question.closed !== true) count += 1;
  }
  for (const approval of space.approvals) {
    if (approval.decided == null && approval.expired !== true) count += 1;
  }
  for (const card of space.groupApprovals) {
    if (!("conversation" in card) && card.decided == null && card.expired !== true) count += 1;
  }
  for (const request of space.vaultRequests) {
    if (!request.saved && !request.declined && request.expired !== true) count += 1;
  }
  for (const wait of Object.values(space.waiting)) {
    if (wait && wait.reason === "takeover" && wait.answer !== "not_now") count += 1;
  }
  return count;
}

function requireGroupPost(group: Group): void {
  if (!readsGroup(group)) throw refuseCommand("not_found", "no such Group");
  const role = groupRole(group);
  if (role !== "post" && role !== "manage") {
    throw refuseCommand("forbidden", "the User cannot post in the Group");
  }
}

function requireTask(task: TaskView): TaskView {
  const group = space.groups.find((known) => known.id === task.group);
  if (group) {
    if (!readsGroup(group)) throw refuseCommand("not_found", "no such Task");
    return task;
  }
  const board = boardFor(task.group);
  if (!board || boardRole(board) === null) throw refuseCommand("not_found", "no such Task");
  return task;
}

function requireTaskManager(task: TaskView): void {
  requireTask(task);
  const group = space.groups.find((known) => known.id === task.group);
  const role = group ? groupRole(group) : boardRole(boardFor(task.group)!);
  if (!group && role !== "post" && role !== "manage") {
    throw refuseCommand("forbidden", "the User cannot post in the Board");
  }
  if (task.owner !== account.id && role !== "manage") {
    throw refuseCommand("forbidden", "only the Task owner or a Group manager changes it");
  }
}

function nextTaskId(): string {
  let index = space.tasks.length + 1;
  while (space.tasks.some((task) => task.task === `t${index}`)) index += 1;
  return `t${index}`;
}

function nextBoardId(): string {
  let index = space.boards.length + 1;
  while (space.boards.some((board) => board.board === `board${index}`)) index += 1;
  return `board${index}`;
}

function addTaskMessage(group: { id: string }, text: string, replyTo?: string): Message {
  const message: Message = {
    id: `gm${space.groupMessages.length + 1}`,
    chat: group.id,
    author: { kind: "user", id: account.id },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: String(space.seq + 1),
    run: null,
    file: null,
    ...(replyTo ? { reply_to: replyTo, thread_id: replyTo } : {}),
  };
  space.groupMessages.push(message);
  recordGroupThread(group, message);
  emit("neha.message.added", {
    chat: group.id,
    message: message.id,
    text,
    file: null,
    run: null,
    ...(replyTo ? { reply_to: replyTo, thread_id: replyTo } : {}),
  });
  return message;
}

function taskState(task: TaskView): TaskView["state"] {
  if (task.state !== "waiting" && task.state !== "ready") return task.state;
  return task.needs.every((need) =>
    space.tasks.some((known) => known.task === need && known.state === "completed"),
  )
    ? "ready"
    : "waiting";
}

// A send or a decision can be held open, so a test can act while the Space
// has not answered yet.
let sendGate: Promise<void> | null = null;
let sendAckGate: Promise<void> | null = null;
let openSendAck: (() => void) | null = null;
// A send whose answer is lost: the Message is recorded, as a Space that took it
// and never answered records it. The test states the answer, the way it states a
// refusal.
let sendAckLost: unknown = null;
let openSend: (() => void) | null = null;
// A create can be held open, so a test can act while the Space has not answered
// it yet.
let createGate: Promise<void> | null = null;
let openCreate: (() => void) | null = null;
let decideGate: Promise<void> | null = null;
let openDecide: (() => void) | null = null;
let approvalGate: Promise<void> | null = null;
let openApproval: (() => void) | null = null;
let questionGate: Promise<void> | null = null;
let openQuestion: (() => void) | null = null;
// A rule read for one Bot can be held open, so a test can move to another page
// while the answer the first page asked for is still in flight.
let ruleGate: { bot: string; gate: Promise<void>; open: () => void } | null = null;
// Memory reads can be held open, so a test can answer two reads in the order it
// chooses. Each read answers with the entries it held when it was asked, so an
// answer that leaves later speaks about a newer record.
let holdingMemories = false;
// One Bot's details read can be held open, so a test can see the panel before
// the Space answers it.
let botShowGate: Promise<void> | null = null;
let openBotShow: (() => void) | null = null;
let botShowSnapshot = false;
let listGate: Promise<void> | null = null;
let openList: (() => void) | null = null;
// One package's own page can be held open, so a test can leave the view while
// the answer its read asked for is still in flight.
let detailGate: Promise<void> | null = null;
let openDetail: (() => void) | null = null;
// One browse entry's preview can be held open, so a test can leave the tab or
// the view while the answer its read asked for is still in flight.
let previewGate: Promise<void> | null = null;
let openPreview: (() => void) | null = null;
// The browse read can be held open, so a test can switch tabs while the indexes
// are still being read.
let browseGate: Promise<void> | null = null;
let openBrowse: (() => void) | null = null;
// One event a stopped Run's end transaction writes: the interrupted actions'
// ends, then the Run's own.
interface StopEndEvent {
  kind: EventKind;
  data: Record<string, unknown>;
}
// A stopped Run's end events can be held back, so a test can read the page
// between the Stop answer and the record's events.
let holdStopEvent = false;
let heldStopEnds: StopEndEvent[] = [];

// The URL a browser sign-in is opened at: the Space's own origin, never the
// provider's. The bind route sets the Space's cookie and redirects to the
// provider, so the page opens exactly this URL and adds nothing to it.
export function bindUrl(signIn: string): string {
  return `${window.location.origin}/api/mcp/signin/bind?sign_in=${signIn}`;
}

// The browser callback an Admin registers with an authorization server. The
// Space derives it from the origin the browser reached it at.
export function oauthRedirectUri(): string {
  return `${window.location.origin}/api/mcp/signin`;
}

// The fixed explanation the Space's poll reports for a browser sign-in a newer
// one replaced: an account keeps one pending browser sign-in at a time, so a
// second start fails the first. Mirrors the Space's own constant.
export const signInReplacedReason = "a newer sign-in replaced this one";

// The fixed explanation the fake Space's poll reports for a sign-in it refused.
export const signInRefusedReason = "the sign-in was refused";

// A small app Card's HTML, as the Space stores it in a File: a Card is an HTML
// document, and the client reads it through the File download path.
export const appHtml = [
  "<!doctype html>",
  "<html>",
  "<head><title>Test card</title></head>",
  "<body><p>Hello from the card.</p></body>",
  "</html>",
].join("");

// The File the fake Space stores the app's HTML in.
export const appFile: FileSummary = {
  id: "f2",
  chat: "h1",
  name: "card.html",
  media_type: "text/html",
  size: appHtml.length,
  sha256: "cd".repeat(32),
  author: { kind: "bot", id: "b1" },
  at: "2026-01-01T00:00:00.000Z",
  seq: "3",
};

// The Card a tool's result carries: the app's File, the call it ran with, and
// the object it answered.
export const appCard: Card = {
  kind: "app",
  file: appFile.id,
  input: { query: "hello" },
  result: { answer: 42 },
  csp: null,
};

// One Page as `page_show` answers it: the metadata, and the version the
// viewer's content route would serve. A test names the fields it reads and
// leaves the rest as the fake Space's first Page.
export function pageOf(overrides: Partial<PageView> = {}): PageView {
  return {
    id: "pg1",
    chat: "h1",
    owner: "u1",
    bot: "b1",
    title: "Q3 report",
    access: { kind: "owner_only" },
    read_only: false,
    current_version: 1,
    media_type: "text/html",
    size: 120,
    sha256: "ef".repeat(32),
    created: "2026-01-01T00:00:00.000Z",
    updated: "2026-01-01T00:00:00.000Z",
    seq: "5",
    ...overrides,
  };
}

// One File as the record holds it, with the fields a test does not name left
// as the fake Space's first File a Bot delivered.
export function fileOf(overrides: Partial<FileSummary> = {}): FileSummary {
  return {
    id: "lf1",
    chat: "h1",
    name: "report.html",
    media_type: "text/html",
    size: 1200,
    sha256: "ab".repeat(32),
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    at: new Date().toISOString(),
    seq: "6",
    ...overrides,
  };
}

// One Standing Work as the Bot details tab reads it. Tests change only the
// fields their case is about; the rest stay fixed and deterministic.
export function standingWorkOf(overrides: Partial<StandingWorkView> = {}): StandingWorkView {
  return {
    work: "sw1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "Weekly report",
    trigger: { kind: "schedule", daily: { time: "09:00" } },
    prompt: "Write the weekly report.",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: "2026-01-09T09:00:00.000Z",
    failures: 0,
    seq: "1",
    ...overrides,
  };
}

// One Firing in a Standing Work's recent history.
export function standingFireOf(
  overrides: Partial<StandingWorkFireView> = {},
): StandingWorkFireView {
  return {
    scheduled_at: "2026-01-08T09:00:00.000Z",
    fired_at: "2026-01-08T09:00:01.000Z",
    outcome: { kind: "started", run: "sr1" },
    run_status: "succeeded",
    run_error: null,
    ...overrides,
  };
}

// A copy of one Page, so a caller cannot change the fake Space's own state
// through the answer it renders.
function copyPage(view: PageView): PageView {
  return {
    ...view,
    access:
      view.access.kind === "people"
        ? { kind: "people", users: [...view.access.users] }
        : { ...view.access },
  };
}

function sameNotificationScope(left: NotificationScope, right: NotificationScope): boolean {
  if (left.kind !== right.kind) return false;
  if (left.kind === "bot" && right.kind === "bot") return left.bot === right.bot;
  if (left.kind === "group" && right.kind === "group") return left.group === right.group;
  if (left.kind === "board" && right.kind === "board") return left.board === right.board;
  return true;
}

// Answers the client's HTTP calls from the fake Space: the File download path,
// which is how an app Card's HTML arrives, and the sign-out route, whose body
// says which sessions it ends.
export function serveFiles() {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(url, "http://space.test").pathname;
    if (path === "/api/logout") {
      const body = JSON.parse(String(init?.body ?? "{}")) as { all?: boolean };
      if (space.logoutFails) {
        return new Response(JSON.stringify({ code: "internal", message: "the Space failed" }), {
          status: 500,
          headers: { "content-type": "application/json" },
        });
      }
      space.loggedOut = body.all === true ? "all" : "current";
      return new Response(JSON.stringify({ signed_out: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    // The Page viewer's frame reads the current HTML from this same-origin
    // route, which checks the reader's access on every request.
    if (path.startsWith("/api/pages/") && path.endsWith("/content")) {
      const page = decodeURIComponent(
        path.slice("/api/pages/".length, path.length - "/content".length),
      );
      if (space.pagePrivate[page] === true) return new Response("not found", { status: 404 });
      const html = space.pageContents[page];
      if (html === undefined) return new Response("not found", { status: 404 });
      return new Response(html, {
        status: 200,
        headers: {
          "content-type": "text/html",
          "content-security-policy": "default-src 'none'; script-src 'unsafe-inline'",
        },
      });
    }
    if (!path.startsWith("/api/files/")) return new Response("not found", { status: 404 });
    const id = decodeURIComponent(path.slice("/api/files/".length));
    const html = space.fileContents[id];
    if (html === undefined) return new Response("not found", { status: 404 });
    return new Response(html, { status: 200, headers: { "content-type": "text/html" } });
  });
}

// One browser sign-in the fake Space started.
interface SignInFlow {
  id: string;
  server: string | null;
  name: string | null;
  url: string | null;
  scope: "space" | "user";
  done: boolean;
}

// What a started sign-in's next poll answers. The newest flow's state is the
// test's `signInState` knob; an older flow keeps what the Space recorded when a
// newer start replaced it.
function signInStateOf(id: string): "pending" | "finished" | "failed" {
  if (space.signIns.at(-1)?.id === id) return space.signInState;
  return space.signInStates[id] ?? "pending";
}

// The identifier the fake Space gives the next server it records: the first
// free `s<n>`, so a fixture server cannot make two rows share an id.
function nextServerId(): string {
  const taken = new Set(space.servers.map((server) => server.server));
  let index = 1;
  while (taken.has(`s${index}`)) index += 1;
  return `s${index}`;
}

export const space = {
  account,
  bot,
  otherBot,
  thirdBot,
  sharedBot,
  computer,
  otherComputer,
  hostedComputer,
  chat,
  groups: [] as Group[],
  /// The Subagent rows `subagent_list` answers in a test.
  subagentRows: [] as Array<{
    subagent: string;
    title: string;
    status: RunStatus;
    runs: number;
    can_stop?: boolean;
  }>,
  boards: [] as BoardView[],
  tasks: [] as TaskView[],
  // The recent unread Board Task outcomes attention_list answers, and what the
  // digest snapshot reads. Tests set the outcomes and may override any snapshot
  // field; a call with fewer than two items answers no summary.
  recentOutcomes: [] as BoardTaskOutcome[],
  digestSeenAt: null as string | null,
  digestSnapshot: null as Partial<DigestSnapshotResult> | null,
  digestCalls: 0,
  digestAcks: 0,
  groupMessages: [] as Message[],
  groupApprovals: [] as GroupApproval[],
  groupCreates: [] as {
    name: string;
    description?: string;
    users?: string[];
    bots?: string[];
    public?: boolean;
  }[],
  // The Group updates the Space was asked for, in order.
  groupUpdates: [] as {
    group: string;
    name?: string | null;
    description?: string | null;
    clear_description?: boolean;
  }[],
  groupMemberAdds: [] as { group: string; member: Group["members"][number]["member"] }[],
  groupMemberRemoves: [] as { group: string; member: Group["members"][number]["member"] }[],
  groupGrants: [] as { group: string; principal: GroupPrincipal; role: GroupRole }[],
  groupSubscriptions: [] as {
    group: string;
    bot: string;
    subscription: "mentions" | "new_threads";
  }[],
  groupGrantRevokes: [] as { group: string; principal: GroupPrincipal }[],
  groupThreads: [] as ThreadSummary[],
  threadReadDelay: null as null | (() => Promise<void>),
  groupLeaves: [] as string[],
  groupDeletes: [] as string[],
  boardCreates: [] as {
    name: string;
    users: string[];
    bots: string[];
    claimants: string[];
    tags: string[];
    public: boolean;
  }[],
  boardUpdates: [] as {
    board: string;
    name?: string | null;
    claimants?: string[] | null;
    tags?: string[] | null;
  }[],
  boardDeletes: [] as string[],
  boardGrants: [] as {
    board: string;
    principal: GroupPrincipal;
    role: GroupRole;
  }[],
  boardGrantRevokes: [] as { board: string; principal: GroupPrincipal }[],
  boardArchives: [] as { board: string; archived: boolean }[],
  boardCanvases: {} as Record<string, CanvasView>,
  boardLibraries: {} as Record<string, BoardLibraryResult>,
  boardFileDeletes: [] as { board: string; file: string }[],
  taskCreates: [] as {
    group: string;
    text: string;
    assignee?: string | null;
    tags: string[];
    needs: string[];
  }[],
  taskPromotes: [] as {
    message: string;
    assignee?: string | null;
    tags: string[];
    needs: string[];
  }[],
  taskUpdates: [] as {
    task: string;
    assignee?: string | null;
    tags?: string[] | null;
    needs?: string[] | null;
  }[],
  taskCancels: [] as string[],
  taskReopens: [] as string[],
  notificationMutes: [] as { scope: NotificationScope; muted: boolean }[],
  // The signed-in User's sending preference, and the mode each send named.
  inFlightMode: "steer" as InFlightMode,
  // How often the signed-in User's Bots ask before acting.
  approvalMode: "standard" as ApprovalMode,
  // The Space's recorded review Model choice, and the Model Auto review uses.
  reviewModelConfigured: null as string | null,
  reviewModelEffective: null as EffectiveReviewModel | null,
  reviewModelAvailable: null as boolean | null,
  // The review Model choices the Space was asked to store.
  reviewModelSets: [] as (string | null)[],
  // An older Space that predates review Models in preference_list omits the
  // two fields while still answering the older ones.
  omitReviewModelFields: false,
  storedNotificationMutes: [] as NotificationList["mutes"],
  presenceReports: [] as { active: boolean; conversation: string | null }[],
  botDeletes: [] as string[],
  runConversations: {} as Record<string, string>,
  runBots: {} as Record<string, string>,
  otherChat,
  thirdChat,
  asked: [] as string[],
  // Every command the client sent, with its arguments as they arrived: a test
  // reads the boundary rather than what a case chose to keep, so an argument
  // the client should not have sent shows up.
  frames: [] as { name: string; args?: unknown }[],
  sent: [] as unknown[],
  // The timeout each command reached the fake Space with, so a test can see a
  // command that names its own wait.
  timeouts: {} as Record<string, number | undefined>,
  // The MCP servers the Space lists, the packages the Admin installed, and the
  // Space's skills. The commands that change them answer from these.
  servers: [searchServer, reportServer, stdioServer] as McpServer[],
  // The OAuth facts `mcp_oauth_info` answers with, keyed by server and merged
  // over the defaults. A test names the redirect URI or the effective client
  // when the defaults are not what it exercises.
  oauthInfo: {} as Record<string, Partial<CommandResultMap["mcp_oauth_info"]>>,
  packages: [installedPackage] as InstalledPackage[],
  skills: [spaceSkill] as Skill[],
  // The slower capability reads. A test names exact answers when the default
  // connected tools or generated script contents are not what it exercises.
  mcpTools: {} as Record<string, McpTool[]>,
  // What `mcp_app_call` and `mcp_app_resource` answer, and the calls the client
  // relayed. An app never sends a credential: the Space reads it from the
  // reader's own Vault, so these arguments are all the client said.
  mcpAppCallReply: null as McpAppCallResult | null,
  mcpAppResourceReply: null as McpAppResourceResult | null,
  mcpAppCalls: [] as {
    message: string;
    tool: string;
    arguments: unknown;
    confirmed?: boolean;
  }[],
  mcpAppResources: [] as { message: string; uri: string }[],
  // The app context each send carried, as the client submitted it.
  appContextsSent: [] as Array<{
    chat: string;
    entries: Array<{ message: string; text: string }>;
  }>,
  skillDetails: {} as Record<string, SkillDetail>,
  // The packages the Space's indexes offer, like plugin_browse answers. A test
  // replaces the view to choose the categories, indexes, and entries a page
  // reads.
  browse: defaultBrowse() as PackageBrowseView,
  // The page `plugin_preview_index` answers with for one entry, by
  // `${index} ${name}`. An entry a test does not name answers with its own
  // preview of the index's package.
  indexPreviews: {} as Record<string, PackageView>,
  // The lines `plugin_detail` reports as skipped, by package name. A test sets
  // them when an install leaves content out, such as a same-name Space Skill.
  packageSkips: {} as Record<string, string[]>,
  // The connection result an installed preview server starts with, by
  // `${index} ${package} ${server}`. Context7 is public by default; another
  // server starts at sign-in required unless a test says otherwise.
  indexServerStates: {} as Record<
    string,
    { connected: boolean; reason?: "auth_required" | "unreachable" | "failed" }
  >,
  // The package a repository or URL preview reads, by source.
  sourcePreviews: {} as Record<string, PackageView>,
  // The page `plugin_preview_url` answers with, by MCP URL. A URL a test did
  // not register has no preview.
  urlPreviews: {} as Record<string, UrlPreviewView>,
  // The entries `public_directory_search` answers with, and the queries it saw.
  directoryResults: [] as DirectoryEntryView[],
  directoryQueries: [] as string[],
  // The package names whose index install the fake records but answers with a
  // reason the test chose: a timeout-shaped refusal whose install the Space
  // still finished.
  lostIndexInstalls: new Map<string, unknown>(),
  // The source the fake records for an index install, when a test wants it to
  // look like another index installed the same bytes; null records the source
  // the preview page stated.
  indexInstallSource: null as string | null,
  packageOrigins: { g1: "https://index.example.com" } as Record<string, string>,
  removeCleanup: null as string | null,
  // What the newest started sign-in's next poll answers with. A finished
  // sign-in connects the server the start named, or registers the new one; a
  // newer start fails an older pending one with `signInReplacedReason`.
  signInState: "pending" as "pending" | "finished" | "failed",
  // How many browser sign-ins the Space started, and each one in order.
  signInSeq: 0,
  signIns: [] as SignInFlow[],
  signInStates: {} as Record<string, "pending" | "finished" | "failed">,
  files: [] as FileSummary[],
  // The HTML each File holds, so the File download path can answer it.
  fileContents: {} as Record<string, string>,
  // The Pages the Space holds, like `page_show` answers them. A page keeps its
  // current metadata here; the Cards and viewers under test read it again
  // whenever the record says a Page changed.
  pages: [] as PageView[],
  // Pages that exist but that the caller may not read: `page_show` refuses them
  // the way the Space refuses a private Page, without saying it exists.
  pagePrivate: {} as Record<string, boolean>,
  // The HTML each Page's content route answers, by Page. A test may leave one
  // out to model a missing blob.
  pageContents: {} as Record<string, string>,
  // The `page_show` reads the client sent, in order.
  pageShows: [] as string[],
  // The owner writes the client sent, in order.
  pageRenames: [] as { page: string; title: string }[],
  pageSharings: [] as { page: string; access: PageAccess }[],
  pageDeletes: [] as string[],
  // The reader's Library pins as the Space keeps them, by `account:scope`, so
  // they survive a reload the way a browser preference did not.
  libraryPins: {} as Record<string, LibraryPinKey[]>,
  // The pin writes the client sent, in order.
  libraryPinSets: [] as {
    scope: string;
    item_kind: LibraryPinKind;
    item_id: string;
    pinned: boolean;
  }[],
  messages: [] as Message[],
  otherMessages: [] as Message[],
  // What a `search` command answers, by the words the surface sent. The
  // command's own matching and grouping belong to the Space and are tested
  // there; the client surface is tested against the answer it is given.
  searchAnswers: {} as Record<string, SearchResults>,
  // Every `search` command the client sent, with its arguments as they arrived.
  searches: [] as Record<string, unknown>[],
  // A search can be held open, so a test can read the loading state.
  searchDelay: null as null | (() => Promise<void>),
  chats: [chat] as Chat[],
  // Bots the Space lists that the page's Chat list does not carry, so a test
  // can open a Bot whose Chat this page has not read yet.
  extraBots: [] as Bot[],
  // What the Space projects each Chat to be doing. A Chat it omits is idle.
  statuses: {} as Record<string, ChatStatus>,
  // The Run each Chat works on, as the Space projects it: the waiting Run while
  // it waits, else the oldest queued or running Run, else none.
  activeRuns: {} as Record<string, string | null>,
  // Why a Run waits for the User's screen, by Run, as the Space projects it.
  waiting: {} as Record<string, RunWait | undefined>,
  // The takeover answers the client sent, in order.
  takeovers: [] as { run: string; request: string; take_control: boolean }[],
  // What the next takeover answer returns instead of the state the fake Space
  // would derive, so a test can stand a stale or already-resolved answer in.
  takeoverReply: null as null | {
    status: "taking_control" | "declined" | "stale_request" | "already_resolved";
    run_status?: string;
    waiting?: RunWait | null;
  },
  // A takeover answer can be held open while the Computer's grant changes.
  takeoverDelay: null as null | (() => Promise<void>),
  chatDelay: null as null | ((chatId: string) => Promise<void>),
  // A `page_library` read can be held open, so a test can read the loading
  // state and a failed read's retry.
  pageLibraryDelay: null as null | (() => Promise<void>),
  handlers: null as SubscriptionHandlers | null,
  // What the record says about each Run. A Run this map omits has succeeded.
  // A Run can also carry the steps and actions the record holds for it, which
  // is how a reopened Chat shows what the Run already did.
  runs: {} as Record<
    string,
    {
      status: RunView["status"];
      quiet?: boolean;
      position?: number;
      approval?: string;
      steps?: { index: number; tool_calls: number; usage?: Usage | null }[];
      actions?: {
        id: string;
        step: number;
        tool: string;
        arguments?: unknown;
        server?: string | null;
        computer?: string | null;
        status: string;
        error?: string | null;
        image?: string | null;
      }[];
      // The plan the record holds for the Run, when it wrote one.
      plan?: PlanEntry[];
      // Why the Run failed, when it did before any step or action.
      error?: string | null;
      // The token counts the Run reported, as run_show answers them.
      usage?: Usage | null;
      // The last record event that changed the Run's authoritative total.
      usage_seq?: string | null;
    }
  >,
  runShows: [] as string[],
  // The Run inspection commands' configurable answers. `run_listPages` is keyed
  // by the requested `before_seq` (the empty key is the first page); a test can
  // instead set `runList` for the fake's ordinary bot/chat/limit filtering.
  runList: [] as RunListItem[],
  runListNextCursor: null as string | null,
  runListPages: {} as Record<string, RunListResult>,
  runTraces: {} as Record<string, RunTraceResult>,
  runItemDetails: {} as Record<string, RunItemDetailResult>,
  // The Runs the page stopped, in order.
  stoppedRuns: [] as string[],
  // A run_show answer can be held open, so a test can act while it is in flight.
  runHolds: {} as Record<
    string,
    { gate: Promise<void>; release: () => void; fail: () => void } | undefined
  >,
  // Sends that settled in the fake Space.
  sendsDone: 0,
  // Runs the Space accepted, in order.
  sends: 0,
  // The approvals the Space lists for the Chat: the ones still waiting.
  approvals: [] as Approval[],
  // The Vault's mutable state stays on the shared Space so tests can set and
  // read it directly; its domain behavior lives in ./fakeSpace/vault.
  ...emptyVaultState(),
  // The decisions the client sent, in order.
  decisions: [] as { approval: string; allow: boolean; lasting: boolean }[],
  questions: [] as QuestionView[],
  questionDecisions: [] as { question: string; decision: QuestionDecision }[],
  // Commands that race the request's expiry and answer successfully without
  // recording an answer. The expired event arrives separately.
  expiredCommands: [] as string[],
  // Decisions that settled in the fake Space.
  decidesDone: 0,
  ...providerState(),
  // The Computers the Space knows, like computer_list answers. A Bot may move
  // between the paired Local ones.
  computers: computers,
  // The rules each Bot holds, like rule_list answers.
  rules: [] as Rule[],
  // Whether this fake Space speaks the Standing Work protocol. A test clears
  // it to model an older Space whose panel must hide the tab.
  ...standingWorkState(),
  // The memory each Bot holds, by Bot, like memory_list answers. The command's
  // rows name no Bot, so the fake keeps the entries under the Bot they belong
  // to. A test sets them directly; a removal takes one away.
  memories: {} as Record<string, MemoryEntry[]>,
  // The room each kind of memory one Bot has, like memory_list answers.
  memoryLimits: { ...MEMORY_LIMITS } as Record<MemoryKind, number>,
  // The Users the Space lists, and the invitations that still admit one User
  // each. A create adds a pending invitation; its secret appears only in that
  // answer.
  users: defaultUsers() as User[],
  invitations: [] as SpaceInvitation[],
  invitationSeq: 0,
  invitationReads: 0,
  invitationCreates: [] as { label: string; secret: string; recipient?: string }[],
  // Whether a User receives the initial Bot, like `space_settings` answers.
  welcomeBot: true,
  allowPersonalProviders: true,
  defaultMonthlyLimitMicroUsd: null as number | null,
  memberQuotaOverrides: {} as Record<
    string,
    { mode: "default" | "unlimited" | "custom"; limit?: number | null }
  >,
  deploymentCredit: null as import("@/shared/api").SpaceCreditSummary | null,
  // The caller's Primary Bot, like the User projection in `bot_list`.
  primaryBot: null as string | null,
  // Whether the Space offered its one initial Bot to this account.
  primaryBotInitialized: false,
  // Whether this Space runs managed Desktops. The fake starts without them so
  // the many Settings tests keep their Computers section.
  computersCapability: {
    desktops: false,
    limit: 3,
    used: 0,
    space_limit: 10,
    space_used: 0,
    always_on: false,
    compute_supported: false,
    compute_rate_micro_usd_per_hour: 0,
    compute_paused: false,
  } as DesktopCapability,
  // The clients signed in as the account, and the one the caller reads through.
  // The session commands answer from the list, and only that id reads current.
  sessions: defaultSessions() as Session[],
  sessionId: "s2" as string | null,
  sessionRevokes: [] as string[],
  passwordChanges: [] as { current: string; next: string }[],
  // Which clients the sign-out route ended, from its request body, so a test
  // reads what the page asked the Space to do. A test may refuse the route.
  loggedOut: null as "current" | "all" | null,
  logoutFails: false,
  // A create answered from the record keeps no secret; a test may ask for it.
  redactInvitation: false,
  // The People writes the Space was asked for: the roles it changed, the
  // Spaces it transferred, and the invitations it revoked.
  roleChanges: [] as { user: string; role: "admin" | "member" }[],
  transfers: [] as string[],
  invitationRevokes: [] as string[],
  // The Bot updates, in order, with everything the client sent.
  updates: [] as Record<string, unknown>[],
  // The access changes the client sent, in order.
  sharings: [] as { bot: string; access: BotAccess }[],
  // The Bots whose Chat the client opened with `chat_open`, in order.
  chatOpens: [] as string[],
  // The moves and the resets the Space was asked for.
  moves: [] as { bot: string; computer: string }[],
  // The Bots a test created, with what each was asked for.
  creates: [] as {
    name: string;
    computer?: string;
    instructions?: string;
    description?: string;
  }[],
  resets: [] as string[],
  revoked: [] as string[],
  deviceApprovals: [] as string[],
  deviceDenials: [] as string[],
  deviceClient: "pluto · pts-2",
  hosted: false,
  yourSpacesUrl: null as string | null,
  // The name the hosting directory gives this Space, like `space_settings`
  // answers; null on a Local Space and while the directory has no record.
  spaceName: null as string | null,
  // The Hosted Computers the Space was asked to create, and the sharing
  // changes it was asked to make.
  computerCreates: [] as { name: string; sharing: Computer["sharing"] }[],
  computerAdds: [] as { code: string }[],
  computerRenames: [] as { computer: string; name: string }[],
  spaceQuotasUpdates: [] as {
    desktops_per_user: number;
    desktops_per_space: number;
  }[],
  computerWakes: [] as string[],
  computerStops: [] as string[],
  adminComputers: [] as AdminComputer[],
  adminStops: [] as string[],
  computerDeletes: [] as string[],
  computerUpdates: [] as {
    computer: string;
    sharing?: Computer["sharing"] | null;
    workspace?: string | null;
    screen_geometry?: Computer["screen_geometry"];
  }[],
  // The execution policies a Local Computer was asked to adopt.
  computerPolicies: [] as { computer: string; policy: LocalExecutionPolicy }[],
  // The SSH probes, creates, and updates the client sent, and the answer a
  // test makes every probe give; null answers from the inputs alone.
  sshProbes: [] as ComputerSshProbe[],
  sshCreates: [] as ComputerSshCreate[],
  sshUpdates: [] as ComputerSshUpdate[],
  sshProbeReply: null as SshProbeResult | null,
  // The rules the Space was asked to add and to remove.
  ruleAdds: [] as unknown[],
  ruleRemoves: [] as string[],
  // The memory removals the Space was asked for, in order: the Bot the entry
  // must belong to, and the entry.
  memoryRemoves: [] as { bot: string; memory: string }[],
  // The memory saves the Space was asked for, with the whole payload, so a test
  // reads which scope the client wrote and which entry it replaced.
  memorySaves: [] as {
    bot: string;
    kind: MemoryKind;
    scope: MemoryScope;
    scope_id?: string | null;
    text: string;
    replaces?: string;
  }[],
  // The memory reads the Space is holding, oldest first. A test lets one answer
  // with `releaseMemoryRead`, so two reads can land out of the order they were
  // asked for.
  memoryHolds: [] as { release: () => void }[],
  // The gates a test holds one command behind, by name, until it releases them.
  holds: {} as Record<string, Promise<void>[]>,
  // A command the Space refuses, with the error it answers. A test sets one to
  // see what the page does when the Space says no.
  refuse: {} as Record<string, unknown>,
  // The client build the Space serves in its hello; null answers no release.
  helloRelease: null as string | null,
  // When set, the page's protocol is refused and every command fails with it.
  outdatedRelease: null as string | null,
  // Whether the Space advertises the multi-File Message capability.
  messageFilesSupported: true,
  // Whether the Space accepts edited outgoing draft values (protocol 43).
  outgoingDraftEditsSupported: true,
  // The seq of the last event the client read.
  seq: 100,
  // Puts the Space back where a test expects to find it.
  reset() {
    space.inFlightMode = "steer";
    space.approvalMode = "standard";
    space.reviewModelConfigured = null;
    space.reviewModelEffective = null;
    space.reviewModelAvailable = null;
    space.reviewModelSets = [];
    space.recentOutcomes = [];
    space.digestSeenAt = null;
    space.digestSnapshot = null;
    space.digestCalls = 0;
    space.digestAcks = 0;
    space.omitReviewModelFields = false;
    space.helloRelease = null;
    space.outdatedRelease = null;
    space.messageFilesSupported = true;
    space.outgoingDraftEditsSupported = true;
    space.releaseSends();
    space.releaseCreates();
    space.releaseDecide();
    vault.reset();
    space.releaseApprovals();
    space.releaseQuestions();
    space.releaseLists();
    space.releaseDetails();
    space.releasePreview();
    space.releaseBrowse();
    space.releaseMemories();
    space.computer.kind = "local";
    space.computer.online = true;
    space.computer.name = "Workstation";
    space.computer.sharing = "shared";
    space.computer.space = false;
    space.computer.workspace = "/w";
    space.computer.id = "p1";
    space.computer.screen = false;
    space.computer.supports_local_viewing = false;
    space.computer.supports_local_control = false;
    space.computer.screen_viewers = undefined;
    space.computer.app_control = false;
    space.computer.permissions = [];
    space.computer.asleep = false;
    space.computer.starting = false;
    delete space.computer.execution_policy;
    delete space.otherComputer.execution_policy;
    delete space.hostedComputer.execution_policy;
    delete space.computer.restoring;
    space.otherComputer.kind = "local";
    space.otherComputer.online = false;
    space.otherComputer.name = "Laptop";
    space.otherComputer.sharing = "shared";
    space.otherComputer.space = false;
    space.otherComputer.workspace = "/other";
    space.otherComputer.id = "p9";
    space.otherComputer.screen = false;
    space.otherComputer.supports_local_viewing = false;
    space.otherComputer.supports_local_control = false;
    space.otherComputer.screen_viewers = undefined;
    space.otherComputer.app_control = false;
    space.otherComputer.permissions = [];
    space.otherComputer.asleep = false;
    space.otherComputer.starting = false;
    delete space.otherComputer.restoring;
    space.computer.supports_grants = true;
    space.computer.supports_full_access = true;
    space.otherComputer.supports_grants = true;
    space.otherComputer.supports_full_access = true;
    space.computer.sandboxed = true;
    space.otherComputer.sandboxed = true;
    space.hostedComputer.sandboxed = true;
    space.hostedComputer.workspace = "/hosted";
    // A revocation marks a shared fixture unpaired; every test starts with the
    // Space's ordinary answer, where pairing is not a fact the record names.
    delete space.computer.paired;
    delete space.otherComputer.paired;
    delete space.hostedComputer.paired;
    space.hostedComputer.kind = "hosted";
    space.hostedComputer.name = "Space Computer";
    space.hostedComputer.sharing = "shared";
    space.hostedComputer.space = true;
    space.hostedComputer.screen = true;
    space.hostedComputer.supports_local_viewing = false;
    space.hostedComputer.supports_local_control = false;
    space.hostedComputer.screen_viewers = undefined;
    space.hostedComputer.app_control = false;
    space.hostedComputer.permissions = [];
    space.hostedComputer.online = true;
    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = false;
    delete space.hostedComputer.restoring;
    // A test that created a Computer leaves the first three in place.
    space.computers = computers;
    space.bot.name = "Scout";
    space.bot.instructions = null;
    space.bot.description = null;
    delete space.bot.workspace_dir;
    space.bot.computer = "p1";
    space.bot.full_access = false;
    space.bot.manage_bots = false;
    space.bot.grants = [];
    space.bot.read_grants = [];
    space.bot.thinking = null;
    space.bot.model = null;
    space.bot.response_mode = "mentions";
    space.bot.usage = botUsageOf();
    space.bot.access = { kind: "owner_only" };
    space.otherBot.response_mode = "mentions";
    space.otherBot.instructions = null;
    space.otherBot.description = null;
    delete space.otherBot.workspace_dir;
    space.otherBot.usage = botUsageOf();
    space.otherBot.access = { kind: "owner_only" };
    space.otherBot.manage_bots = false;
    space.otherBot.computer = "p1";
    space.thirdBot.response_mode = "mentions";
    space.thirdBot.instructions = null;
    space.thirdBot.description = null;
    delete space.thirdBot.workspace_dir;
    space.thirdBot.usage = botUsageOf();
    space.thirdBot.access = { kind: "owner_only" };
    space.thirdBot.manage_bots = false;
    space.sharedBot.response_mode = "mentions";
    space.sharedBot.usage = botUsageOf();
    space.sharedBot.access = { kind: "named", users: ["u1"] };
    space.sharedBot.name = "Aria";
    space.sharedBot.instructions = null;
    space.sharedBot.description = null;
    delete space.sharedBot.workspace_dir;
    space.sharedBot.manage_bots = false;
    space.asked = [];
    space.frames = [];
    space.sent = [];
    space.timeouts = {};
    space.files = [];
    space.fileContents = {};
    space.pages = [];
    space.pagePrivate = {};
    space.pageContents = {};
    space.pageShows = [];
    space.pageRenames = [];
    space.pageSharings = [];
    space.pageDeletes = [];
    space.libraryPins = {};
    space.libraryPinSets = [];
    space.messages = [];
    space.otherMessages = [];
    space.searchAnswers = {};
    space.searches = [];
    space.searchDelay = null;
    space.chats = [chat];
    resetBoardTask(space);
    space.groupMessages = [];
    space.groupApprovals = [];
    space.groupCreates = [];
    space.groupUpdates = [];
    space.groupMemberAdds = [];
    space.groupMemberRemoves = [];
    space.threadReadDelay = null;
    space.groupLeaves = [];
    space.groupDeletes = [];
    space.notificationMutes = [];
    space.storedNotificationMutes = [];
    space.presenceReports = [];
    space.botDeletes = [];
    space.runConversations = {};
    space.runBots = {};
    space.extraBots = [];
    space.servers = [searchServer, reportServer, stdioServer];
    space.oauthInfo = {};
    space.packages = [installedPackage];
    space.skills = [spaceSkill];
    space.mcpTools = {};
    space.mcpAppCallReply = null;
    space.mcpAppResourceReply = null;
    space.mcpAppCalls = [];
    space.mcpAppResources = [];
    space.appContextsSent = [];
    space.skillDetails = {};
    space.browse = defaultBrowse();
    space.indexPreviews = {};
    space.packageSkips = {};
    space.indexServerStates = {};
    space.sourcePreviews = {};
    space.lostIndexInstalls = new Map();
    space.indexInstallSource = null;
    space.packageOrigins = { g1: "https://index.example.com" };
    space.removeCleanup = null;
    space.signInState = "pending";
    space.signInSeq = 0;
    space.signIns = [];
    space.signInStates = {};
    space.bot.mcps = [searchServer.server];
    space.bot.skills = [spaceSkill.id];
    space.otherBot.mcps = [];
    space.otherBot.skills = [];
    space.thirdBot.mcps = [];
    space.thirdBot.skills = [];
    space.statuses = {};
    space.activeRuns = {};
    space.waiting = {};
    space.takeovers = [];
    space.takeoverReply = null;
    space.takeoverDelay = null;
    space.chatDelay = null;
    space.pageLibraryDelay = null;
    space.handlers = null;
    space.runs = {};
    space.runShows = [];
    space.runList = [];
    space.runListNextCursor = null;
    space.runListPages = {};
    space.runTraces = {};
    space.runItemDetails = {};
    space.stoppedRuns = [];
    space.runHolds = {};
    space.sendsDone = 0;
    space.sends = 0;
    space.approvals = [];
    resetVault(space);
    space.decisions = [];
    space.questions = [];
    space.questionDecisions = [];
    space.expiredCommands = [];
    space.decidesDone = 0;
    resetProviders(space);
    space.rules = [];
    resetGroups(space);
    resetStandingWork(space);
    space.memories = {};
    space.memoryLimits = { ...MEMORY_LIMITS };
    space.updates = [];
    space.sharings = [];
    space.chatOpens = [];
    space.moves = [];
    space.creates = [];
    for (const key of Object.keys(made)) delete made[key];
    madeBots = 0;
    space.resets = [];
    space.revoked = [];
    space.deviceApprovals = [];
    space.deviceDenials = [];
    space.deviceClient = "pluto · pts-2";
    space.hosted = false;
    space.yourSpacesUrl = null;
    space.computerCreates = [];
    space.computerAdds = [];
    space.computerRenames = [];
    space.spaceQuotasUpdates = [];
    space.computerWakes = [];
    space.computerStops = [];
    space.adminComputers = [];
    space.adminStops = [];
    space.computerDeletes = [];
    space.computerUpdates = [];
    space.computerPolicies = [];
    space.sshProbes = [];
    space.sshCreates = [];
    space.sshUpdates = [];
    space.sshProbeReply = null;
    space.ruleAdds = [];
    space.ruleRemoves = [];
    space.memorySaves = [];
    space.memoryRemoves = [];
    space.account.is_admin = true;
    space.account.role = "owner";
    space.hosted = false;
    space.yourSpacesUrl = null;
    space.spaceName = null;
    space.users = defaultUsers();
    space.invitations = [];
    space.invitationSeq = 0;
    space.invitationReads = 0;
    space.invitationCreates = [];
    space.welcomeBot = true;
    space.allowPersonalProviders = true;
    space.defaultMonthlyLimitMicroUsd = null;
    space.memberQuotaOverrides = {};
    space.deploymentCredit = null;
    space.primaryBot = null;
    space.primaryBotInitialized = false;
    initialBots = 0;
    space.computersCapability = {
      desktops: false,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
      compute_supported: false,
      compute_rate_micro_usd_per_hour: 0,
      compute_paused: false,
    };
    space.sessions = defaultSessions();
    space.sessionId = "s2";
    space.sessionRevokes = [];
    space.passwordChanges = [];
    space.loggedOut = null;
    space.logoutFails = false;
    space.redactInvitation = false;
    space.roleChanges = [];
    space.transfers = [];
    space.invitationRevokes = [];
    space.refuse = {};
    space.seq = 100;
    FakeCommands.current = null;
    ruleGate = null;
    openBotShow?.();
    openBotShow = null;
    botShowGate = null;
    botShowSnapshot = false;
    sendAckLost = null;
    sendAckGate = null;
    openSendAck = null;
    holdStopEvent = false;
    heldStopEnds = [];
  },
  // Holds a recorded Message's acknowledgement open, after its Run exists.
  holdSendAck() {
    sendAckGate = new Promise<void>((resolve) => {
      openSendAck = resolve;
    });
  },
  releaseSendAck() {
    openSendAck?.();
    openSendAck = null;
    sendAckGate = null;
  },
  holdSends() {
    sendGate = new Promise<void>((resolve) => {
      openSend = resolve;
    });
  },
  releaseSends() {
    openSend?.();
    openSend = null;
    sendGate = null;
  },
  // Holds the end event of a stopped Run, so the Stop answer can be read before
  // the record's event lands.
  holdStopEvents() {
    holdStopEvent = true;
  },
  // Emits the end events the held Stop answers deferred.
  releaseStopEvents() {
    holdStopEvent = false;
    for (const event of heldStopEnds.splice(0)) emit(event.kind, event.data);
  },
  // Makes the next `message_send` record its Message and lose the answer given,
  // as a Space that took the Message and never answered does.
  loseSendAnswer(error: unknown) {
    sendAckLost = error;
  },
  // Holds one Bot's details read open, so a test can see the panel before the
  // Space has answered it.
  holdBotShow(snapshot = false) {
    botShowSnapshot = snapshot;
    botShowGate = new Promise<void>((resolve) => {
      openBotShow = resolve;
    });
  },
  releaseBotShow() {
    openBotShow?.();
    openBotShow = null;
    botShowGate = null;
    botShowSnapshot = false;
  },
  // Holds a create open, so a test can act while the Space has not answered it.
  holdCreates() {
    createGate = new Promise<void>((resolve) => {
      openCreate = resolve;
    });
  },
  releaseCreates() {
    openCreate?.();
    openCreate = null;
    createGate = null;
  },
  // Holds one Bot's rule reads open, so a test can act while that Bot's page
  // is still waiting on the rules its own write asked to read again.
  holdRules(bot: string) {
    let open!: () => void;
    const gate = new Promise<void>((resolve) => {
      open = resolve;
    });
    ruleGate = { bot, gate, open };
  },
  // Lets the held rule reads answer.
  releaseRules() {
    ruleGate?.open();
    ruleGate = null;
  },
  // Holds every memory read open, so a test can answer the reads in the order it
  // chooses rather than the order the page asked for them.
  holdMemories() {
    holdingMemories = true;
    space.memoryHolds = [];
  },
  // Lets the held memory read at `which` answer, counted from the oldest.
  // Holds the next answer of one command until the test calls the returned
  // release, so a slow read can land after the User has already acted.
  holdCommand(name: string): () => void {
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    space.holds[name] = [...(space.holds[name] ?? []), gate];
    return release;
  },
  releaseMemoryRead(which = 0) {
    const [held] = space.memoryHolds.splice(which, 1);
    held?.release();
  },
  // Lets every held memory read answer, oldest first.
  releaseMemories() {
    holdingMemories = false;
    const held = space.memoryHolds.splice(0);
    for (const hold of held) hold.release();
  },
  // An approval read can be held open, so a test can answer while the Space's
  // word about the record is still in flight.
  holdApprovals() {
    approvalGate = new Promise<void>((resolve) => {
      openApproval = resolve;
    });
  },
  releaseApprovals() {
    openApproval?.();
    openApproval = null;
    approvalGate = null;
  },
  holdQuestions() {
    questionGate = new Promise<void>((resolve) => {
      openQuestion = resolve;
    });
  },
  releaseQuestions() {
    openQuestion?.();
    openQuestion = null;
    questionGate = null;
  },
  holdDecide() {
    decideGate = new Promise<void>((resolve) => {
      openDecide = resolve;
    });
  },
  releaseDecide() {
    openDecide?.();
    openDecide = null;
    decideGate = null;
  },
  holdVaultList() {
    vault.holdVaultList();
  },
  releaseVaultList() {
    vault.releaseVaultList();
  },
  useVault(entry: string, bot: string, at = "2026-01-01T00:00:00.000Z") {
    vault.useVault(entry, bot, at);
  },
  holdVault() {
    vault.holdVault();
  },
  releaseVault() {
    vault.releaseVault();
  },
  // A library read can be held open, so a test can see the view while its
  // first list is still in flight.
  holdLists() {
    listGate = new Promise<void>((resolve) => {
      openList = resolve;
    });
  },
  releaseLists() {
    openList?.();
    openList = null;
    listGate = null;
  },
  // A package's own page can be held open, so a test can leave the view while
  // the answer its read asked for is still in flight.
  holdDetails() {
    detailGate = new Promise<void>((resolve) => {
      openDetail = resolve;
    });
  },
  releaseDetails() {
    openDetail?.();
    openDetail = null;
    detailGate = null;
  },
  // The browse read can be held open, so a test can switch tabs while the
  // indexes are still being read.
  holdBrowse() {
    browseGate = new Promise<void>((resolve) => {
      openBrowse = resolve;
    });
  },
  releaseBrowse() {
    openBrowse?.();
    openBrowse = null;
    browseGate = null;
  },
  // A browse entry's preview can be held open, so a test can leave the tab or
  // the view while the answer its read asked for is still in flight.
  holdPreview() {
    previewGate = new Promise<void>((resolve) => {
      openPreview = resolve;
    });
  },
  releasePreview() {
    openPreview?.();
    openPreview = null;
    previewGate = null;
  },
  holdRunShow(run: string) {
    let release!: () => void;
    let fail!: () => void;
    const gate = new Promise<void>((resolve, reject) => {
      release = resolve;
      fail = () => reject(new Error("the run_show answer was lost"));
    });
    space.runHolds[run] = { gate, release, fail };
  },
  // Lets every read held about one Run answer, after the page moved on.
  releaseRunShow(run: string) {
    space.runHolds[run]?.release();
    space.runHolds[run] = undefined;
  },
  // A page that reconnects reads a snapshot of the events it missed, and the
  // Space says the cursor it now holds. This is what a real reconnect delivers.
  resume(events: RecordEvent[]) {
    space.seq += 1;
    space.handlers?.onSnapshot?.(events, `s${space.seq}`, true);
  },
  // The Space removed one installed package: its servers and its skills leave
  // the lists, and the record tells every signed-in account with only the
  // package's id. A member sees the rows leave the lists it holds, without
  // ever reading the package list the Admin alone may see.
  removePackage(plugin: string) {
    const removed = space.packages.find((pkg) => pkg.plugin === plugin);
    space.packages = space.packages.filter((pkg) => pkg.plugin !== plugin);
    space.servers = space.servers.filter((server) => server.plugin !== plugin);
    space.skills = space.skills.filter((skill) => skill.plugin !== plugin);
    for (const known of [space.bot, space.otherBot, space.thirdBot, space.sharedBot]) {
      known.mcps = (known.mcps ?? []).filter(
        (server) => !removed?.servers.some((entry) => entry.server === server),
      );
      known.skills = (known.skills ?? []).filter(
        (skill) => !removed?.skills.some((entry) => entry.skill === skill),
      );
    }
    emit("neha.plugin.removed", { plugin });
  },
  // A Bot Message that carries an app Card, as the Space records a tool's
  // result. The Card's HTML becomes the File's bytes, and the Message joins the
  // Chat's record, so chat_read answers with the Card.
  showAppCard(card: Card = appCard, html = appHtml): Message {
    const file = card.file ?? null;
    if (file !== null) {
      space.files = [
        ...space.files.filter((known) => known.id !== file),
        { ...appFile, id: file, size: html.length },
      ];
      space.fileContents = { ...space.fileContents, [file]: html };
    }
    const message: Message = {
      id: `card${space.messages.length + 1}`,
      chat: space.chat.id,
      author: { kind: "bot", id: bot.id },
      acting: "u1",
      text: "Here is the result.",
      at: "2026-01-01T00:00:01.000Z",
      seq: String(space.messages.length + 2),
      run: null,
      file: null,
      card,
    };
    space.messages = [...space.messages, message];
    return message;
  },
  // A Bot Message that carries a Page Card, as the Space records a Bot's first
  // Page save. The Page joins the Space's own state, so `page_show` answers the
  // metadata the Card asks for; the Message joins the Chat's record, so
  // `chat_read` answers with the Card.
  showPageCard(reference: PageCardReference, page: PageView | null = null): Message {
    const shown = page ?? pageOf({ id: reference.page, current_version: reference.version });
    if (!space.pages.some((known) => known.id === shown.id)) {
      space.pages = [...space.pages, copyPage(shown)];
    }
    const message: Message = {
      id: `page${space.messages.length + 1}`,
      chat: space.chat.id,
      author: { kind: "bot", id: bot.id },
      acting: "u1",
      text: "",
      at: "2026-01-01T00:00:01.000Z",
      seq: String(space.messages.length + 2),
      run: null,
      file: null,
      card: { kind: "page", input: { page: reference.page, version: reference.version } },
    };
    space.messages = [...space.messages, message];
    return message;
  },
  // The record compacts a Chat: the Message whose cursor is `upToSeq` carries
  // the boundary mark a read answers with, and the summary stays the Model's,
  // never the stream's. The record keeps every Message.
  compact(upToSeq: string, summary = "Earlier Messages were summarized.") {
    // One Chat has at most one boundary: the mark and its summary move to the
    // new Message, and every earlier Message stops carrying both.
    space.messages = space.messages.map((message) => {
      const next: Message = { ...message, compacted: false };
      delete next.compacted_summary;
      if (message.seq === upToSeq) {
        next.compacted = true;
        next.compacted_summary = summary;
      }
      return next;
    });
    emit("neha.chat.compacted", {
      chat: space.chat.id,
      bot: bot.id,
      up_to_seq: upToSeq,
      summary,
    });
  },
  // Tells the page that the record added a Message, with the Card it carries.
  announceCard(message: Message) {
    emit("neha.message.added", {
      chat: message.chat,
      message: message.id,
      text: message.text,
      file: message.file,
      run: message.run,
      ...(message.card ? { card: message.card } : {}),
    });
  },
};

const vault = createVaultDomain({
  space,
  botName: (id) => botFor(id).name,
  emit,
  refuseCommand,
});

// One event the Space writes to the record, delivered live to the page that
// follows it. The commands that change the record write their event, so a page
// hears about its own answer the same way it hears about everyone else's.
function emit(kind: EventKind, data: Record<string, unknown>, at = "2026-01-01T00:00:00.000Z") {
  space.seq += 1;
  space.handlers?.onEvent?.({
    seq: String(space.seq),
    kind,
    version: 1,
    at,
    author: { kind: "user", id: "u1" },
    acting: "u1",
    data,
  } as unknown as RecordEvent);
}

// The client's own decoder rule shapes every frame, and the fake checks with it
// so a wrong-shaped call site fails here instead of passing only against the
// fake. The rule is imported through a promise started here rather than by a
// static import awaited at module load: the UI tests replace the client's
// `Commands` with the fake, and waiting for that mock while it is being created
// would close a module cycle between the fake and the mock.
type CommandShape = (name: string, args?: unknown) => unknown;

let commandShape: CommandShape | null = null;
// The fake refuses a command with the client's own ProtocolError, so the page
// reads it the way it reads the Space's refusal. The class arrives through the
// same promise as the decoder rule: a static import would close a module cycle
// between the fake and the mock that replaces it.
let protocolError: typeof import("@/shared/api").ProtocolError | null = null;
const commandShapeReady: Promise<CommandShape> = import("@/shared/api")
  .then((ws) => {
    commandShape = ws.commandPayload;
    protocolError = ws.ProtocolError;
    return ws.commandPayload;
  })
  .catch(() => {
    // A test can finish before this import lands; the worker then closes and the
    // import rejects. Commands skip the shape check rather than failing late.
    const noShapeCheck: CommandShape = () => {};
    return noShapeCheck;
  });

// One refusal the client reads as the Space's, in the error class the client
// knows. The class has loaded before any command runs.
function refuseCommand(code: string, message: string): Error {
  const ErrorClass = protocolError;
  return ErrorClass ? new ErrorClass(code, message) : new Error(message);
}

// Nothing is returned once the rule has loaded, so a command checks its shape
// without yielding, the way the Space's decoder does.
function checkCommandShape(name: string, args: unknown): void | Promise<void> {
  if (commandShape) {
    commandShape(name, args);
    return;
  }
  return commandShapeReady.then((shape) => {
    shape(name, args);
  });
}

export class FakeCommands {
  onConnectionChange: ((connected: boolean) => void) | null = null;
  onConnectionState: ((connected: boolean) => void) | null = null;
  onOutdated: ((release: string | null) => void) | null = null;
  onComputerChanged: ((computer: string) => void) | null = null;
  static current: FakeCommands | null = null;
  // The fake holds the same connection state contract as the real transport:
  // false until the session greets, true afterwards, and callbacks fire only on
  // a change.
  private connected = false;

  constructor() {
    FakeCommands.current = this;
  }

  isConnected(): boolean {
    return this.connected;
  }

  private setConnected(connected: boolean): void {
    if (this.connected === connected) return;
    this.connected = connected;
    this.onConnectionChange?.(connected);
    this.onConnectionState?.(connected);
  }

  supportsStandingWork(): boolean {
    return space.standingWorkSupported;
  }

  supportsChatSuggestions(): boolean {
    return space.outdatedRelease === null;
  }

  supportsMessageFiles(): boolean {
    return space.messageFilesSupported;
  }

  supportsOutgoingDraftEdits(): boolean {
    return space.outgoingDraftEditsSupported;
  }

  /**
   * Sends one command whose name and arguments the caller narrowed as a pair.
   * The fake answers through the same switch every tuple call uses.
   */
  commandWith<K extends CommandName>(name: K, args: CommandArgs<K>): Promise<CommandResultMap[K]> {
    return this.command(...([name, args] as unknown as CommandCallTuple<K>));
  }

  async subscribe(handlers: SubscriptionHandlers): Promise<void> {
    space.handlers = handlers;
    if (space.outdatedRelease !== null) this.onOutdated?.(space.outdatedRelease);
    this.setConnected(true);
    // A real Space answers a subscribe with one snapshot frame, which a page
    // that asked for no cursor reads as its first page of the record.
    await Promise.resolve();
    handlers.onSnapshot?.([], "", false);
  }

  async close(): Promise<void> {
    space.handlers = null;
    this.setConnected(false);
  }

  async command<K extends CommandName>(...call: CommandCallTuple<K>): Promise<CommandResultMap[K]>;
  async command(
    ...call: [
      name: CommandName,
      args?: unknown,
      timeoutMs?: number,
      commandId?: string,
      options?: CommandOptions,
    ]
  ): Promise<unknown> {
    const [name, args, timeoutMs] = call;
    // A refused protocol fails every read the way the real connection does.
    if (space.outdatedRelease !== null) {
      throw refuseCommand("unsupported_version", "this page needs another build");
    }
    // The real decoder refuses a unit command that names `args` and an argument
    // command that names none. Checking with the client's own rule makes a
    // wrong-shaped call site fail here instead of passing only against the fake.
    const loading = checkCommandShape(name, args);
    if (loading) await loading;
    const gate = space.holds[name]?.shift();
    if (gate) await gate;
    space.asked.push(name);
    space.frames.push({ name, args });
    const refused = space.refuse[name];
    if (refused) throw refused;
    space.timeouts[name] = timeoutMs;
    switch (name) {
      case "preference_list":
        if (space.omitReviewModelFields) {
          return {
            in_flight_mode: space.inFlightMode,
            approval_mode: space.approvalMode,
            auto_review_available:
              space.reviewModelAvailable ?? space.reviewModelEffective !== null,
          } as CommandResultMap["preference_list"];
        }
        return {
          in_flight_mode: space.inFlightMode,
          approval_mode: space.approvalMode,
          auto_review_available: space.reviewModelAvailable ?? space.reviewModelEffective !== null,
          review_model_configured: space.reviewModelConfigured,
          review_model_effective: space.reviewModelEffective
            ? { ...space.reviewModelEffective }
            : null,
        } satisfies CommandResultMap["preference_list"];
      case "preference_set": {
        const mode = (args as { in_flight_mode: InFlightMode }).in_flight_mode;
        space.inFlightMode = mode;
        return {
          user: account.id,
          in_flight_mode: mode,
        } satisfies CommandResultMap["preference_set"];
      }
      case "preference_approval_mode_set": {
        const mode = (args as { approval_mode: ApprovalMode }).approval_mode;
        space.approvalMode = mode;
        return {
          user: account.id,
          approval_mode: mode,
        } satisfies CommandResultMap["preference_approval_mode_set"];
      }
      case "space_review_model_set": {
        const asked = args as { model: string | null };
        space.reviewModelSets.push(asked.model);
        space.reviewModelConfigured = asked.model;
        if (asked.model !== null) {
          const chosen = space.models.find((known) => known.id === asked.model);
          space.reviewModelEffective = {
            id: asked.model,
            name: chosen ? chosen.name : asked.model,
            source: "space",
          };
        } else {
          const fallback =
            space.models.find((known) => known.is_default) ?? space.models[0] ?? null;
          space.reviewModelEffective = fallback
            ? {
                id: fallback.id,
                name: fallback.name,
                source: "default",
              }
            : null;
        }
        return { model: asked.model } satisfies CommandResultMap["space_review_model_set"];
      }
      case "attention_list": {
        // The Space derives one list from live state; the fake answers the
        // waiting items its fixtures hold.
        const at = "2026-01-01T00:00:00.000Z";
        const kindOf = (id: string): "group" | "chat" =>
          space.groups.some((group) => group.id === id) ? "group" : "chat";
        const items: AttentionItem[] = [];
        for (const question of space.questions) {
          if (question.decision || question.expired || question.closed === true) continue;
          // A Group Question belongs to any User who can post there, not only
          // to the acting User; a Chat Question belongs to its acting User.
          const group = space.groups.find((known) => known.id === question.chat);
          if (group) {
            const role = groupRole(group);
            if (role !== "post" && role !== "manage") continue;
          } else if (question.acting !== account.id) continue;
          items.push({
            kind: "question",
            conversation: question.chat,
            conversation_kind: kindOf(question.chat),
            bot: question.bot,
            run: question.run,
            id: question.question,
            created_at: at,
            waiting_on: question.acting,
            summary: question.input.text,
            question: { ...question },
          });
        }
        for (const approval of space.approvals) {
          if (approval.decided != null || approval.expired === true) continue;
          items.push({
            kind: "approval",
            conversation: approval.chat,
            conversation_kind: kindOf(approval.chat),
            bot: approval.bot,
            run: approval.run,
            id: approval.approval,
            created_at: at,
            waiting_on: approval.acting ?? account.id,
            summary: approval.summary,
            approval: { ...approval },
          });
        }
        for (const card of space.groupApprovals) {
          // A bounded projection names no Run, so the fake cannot place it as
          // an answerable item; the App tests use the acting User's full card.
          if ("conversation" in card) continue;
          if (card.decided != null || card.expired === true) continue;
          items.push({
            kind: "approval",
            conversation: card.chat,
            conversation_kind: "group",
            bot: card.bot,
            run: card.run,
            id: card.approval,
            created_at: at,
            waiting_on: card.acting ?? account.id,
            summary: card.summary,
            approval: { ...card },
          });
        }
        for (const request of space.vaultRequests) {
          if (request.saved || request.declined || request.expired === true) continue;
          items.push({
            kind: "credential",
            conversation: request.chat,
            conversation_kind: kindOf(request.chat),
            bot: request.bot,
            run: request.run,
            id: request.request,
            created_at: at,
            waiting_on: account.id,
            summary: request.label,
            request: { ...request },
          });
        }
        for (const [run, wait] of Object.entries(space.waiting)) {
          if (!wait || wait.reason !== "takeover" || wait.answer === "not_now") continue;
          const chat = space.chats.find((known) => space.activeRuns[known.id] === run);
          const boardTask = space.tasks.find(
            (known) =>
              known.active_run === run && space.boards.some((board) => board.board === known.group),
          );
          if (!chat && !boardTask) continue;
          items.push({
            kind: "takeover",
            conversation: chat?.id ?? boardTask!.group,
            conversation_kind: chat ? "chat" : "board",
            bot: chat?.bot ?? boardTask!.claimed_by ?? boardTask!.assignee ?? "b2",
            run,
            id: wait.request ?? run,
            created_at: at,
            waiting_on: account.id,
            summary: wait.text ?? "Take over the screen",
            wait: { ...wait },
          });
        }
        return {
          items,
          recent_outcomes: space.recentOutcomes,
          digest_seen_at: space.digestSeenAt,
        } satisfies CommandResultMap["attention_list"];
      }
      case "digest_snapshot": {
        space.digestCalls += 1;
        const waiting = fakeWaitingCount();
        const unread = space.recentOutcomes.length;
        const backlog = waiting + unread;
        const base: DigestSnapshotResult = {
          waiting,
          unread_outcomes: unread,
          backlog,
          summary: backlog >= 2 ? `目前有 ${backlog} 项待处理进展。` : null,
          summary_source: backlog >= 2 ? "fallback" : null,
          fingerprint:
            backlog >= 2
              ? `fake-${backlog}-${space.recentOutcomes.map((outcome) => outcome.task).join("-")}`
              : null,
        };
        return { ...base, ...space.digestSnapshot } satisfies CommandResultMap["digest_snapshot"];
      }
      case "digest_ack": {
        space.digestAcks += 1;
        space.digestSeenAt = "2026-01-01T00:00:00.000Z";
        const upTo = (args as { up_to_seq?: string } | undefined)?.up_to_seq;
        // An explicit cursor keeps a newer outcome unread; the old no-args
        // shape still marks everything seen.
        space.recentOutcomes =
          upTo === undefined
            ? []
            : space.recentOutcomes.filter((outcome) => {
                try {
                  return BigInt(outcome.seq) > BigInt(upTo);
                } catch {
                  return false;
                }
              });
        return {
          seen_at: space.digestSeenAt,
        } satisfies CommandResultMap["digest_ack"];
      }
      case "provider_list":
        return space.providers.map(providerEntry) satisfies CommandResultMap["provider_list"];
      case "model_list":
        return space.models.map(modelEntry) satisfies CommandResultMap["model_list"];
      case "bot_list": // Each Chat's Bot answers, like the Space lists them, and a Bot the test
        // listed without a Chat comes after them. Only the Bots the caller may
        // use are listed, and each carries `viewer_chat`: the caller's own Chat
        // with it, or null.
        {
          const known = [...space.chats.map((known) => botFor(known.bot)), ...space.extraBots];
          const snapshot = [...new Map(known.map((bot) => [bot.id, bot])).values()]
            .filter(canUseBot)
            .map(viewerBot);
          if (listGate) await listGate;
          return snapshot satisfies CommandResultMap["bot_list"];
        }
      case "chat_list":
        // Like the Space's JSON, each answer carries its own copies, with what
        // the Space projects the Chat to be doing and the Run it follows.
        return space.chats.map((known) => project(known)) satisfies CommandResultMap["chat_list"];
      case "group_list":
      case "group_show":
      case "group_grant_set":
      case "group_bot_subscribe":
      case "group_grant_revoke":
      case "group_threads_list":
        return groupCommand(space, account, emit, refuseCommand, groupRole, name, args);
      case "notification_list":
        return {
          mutes: space.storedNotificationMutes.map((mute) => ({
            scope: { ...mute.scope },
            muted: mute.muted,
          })),
        } satisfies CommandResultMap["notification_list"];
      case "notification_mute": {
        const asked = args as { scope: NotificationScope; muted: boolean };
        space.notificationMutes.push(asked);
        const stored = space.storedNotificationMutes.find((mute) =>
          sameNotificationScope(mute.scope, asked.scope),
        );
        if (stored) stored.muted = asked.muted;
        else space.storedNotificationMutes.push({ ...asked, scope: { ...asked.scope } });
        emit("neha.notification.muted", { user: account.id, ...asked });
        return asked satisfies CommandResultMap["notification_mute"];
      }
      case "presence_report": {
        const asked = args as { active: boolean; conversation: string | null };
        space.presenceReports.push(asked);
        return {} satisfies CommandResultMap["presence_report"];
      }
      case "standing_work_list":
        return standingWorkList(space, args);
      case "standing_work_history":
        return standingWorkHistory(space, args);
      case "standing_work_update":
        return standingWorkUpdate(space, account.id, emit, refuseCommand, args);
      case "standing_work_remove":
        return standingWorkRemove(space, account.id, emit, args);
      case "standing_work_run":
        return standingWorkRun(space, account.id, emit, args);
      case "board_create":
      case "board_update":
      case "board_delete":
      case "board_list":
      case "board_show":
      case "board_grant_set":
      case "board_grant_revoke":
      case "board_archive":
      case "board_canvas_save":
      case "board_library":
      case "board_file_delete":
      case "task_create":
      case "task_promote":
      case "task_update":
      case "task_list":
      case "task_show":
      case "task_cancel":
      case "task_reopen":
        return boardTaskCommand(
          space,
          account,
          emit,
          refuseCommand,
          {
            readsGroup,
            requireGroupPost,
            requireTask,
            requireTaskManager,
            boardFor,
            boardRole,
            nextTaskId,
            nextBoardId,
            addTaskMessage,
            taskState,
            canUseBot,
            botFor,
          },
          name,
          args,
        );
      case "group_create": {
        const asked = args as {
          name: string;
          description?: string;
          users?: string[];
          bots?: string[];
          public?: boolean;
        };
        space.groupCreates.push(asked);
        const id = `g${space.groups.length + 1}`;
        const group: Group = {
          id,
          owner: account.id,
          name: asked.name,
          description: asked.description ?? null,
          created: "2026-01-01T00:00:00.000Z",
          members: [
            { member: { kind: "user", id: account.id }, role: "manage" },
            ...(asked.users ?? []).map((user) => ({
              member: { kind: "user" as const, id: user },
              role: "post" as const,
            })),
            ...(asked.bots ?? []).map((bot) => ({
              member: { kind: "bot" as const, id: bot },
              added_by: account.id,
              role: "post" as const,
              subscription: "mentions" as const,
            })),
          ],
          ...(asked.public ? { everyone: "read" as const } : {}),
          status: "idle",
          active_runs: [],
        };
        space.groups = [...space.groups, group];
        emit("neha.group.created", {
          group: id,
          owner: account.id,
          name: asked.name,
          ...(asked.description === undefined ? {} : { description: asked.description }),
        });
        for (const member of group.members.slice(1)) {
          emit("neha.group.member_added", {
            group: id,
            member: member.member,
            added_by: account.id,
          });
        }
        return {
          group: id,
          created: true,
          user: account.id,
          public: false,
        } satisfies CommandResultMap["group_create"];
      }
      case "group_update": {
        // Only a Group manager changes it, exactly as the Space decides.
        const asked = args as {
          group: string;
          name?: string | null;
          description?: string | null;
          clear_description?: boolean;
        };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        if (groupRole(known) !== "manage") {
          throw refuseCommand("forbidden", "only a Group manager changes it");
        }
        space.groupUpdates.push(asked);
        const changed: Record<string, unknown> = {};
        if (typeof asked.name === "string") {
          known.name = asked.name.trim();
          changed.name = known.name;
        }
        if (asked.clear_description === true) {
          known.description = null;
          changed.clear_description = true;
        } else if (typeof asked.description === "string") {
          known.description = asked.description.trim();
          changed.description = known.description;
        }
        emit("neha.group.updated", { group: known.id, ...changed });
        return { group: known.id, user: account.id } satisfies CommandResultMap["group_update"];
      }
      case "group_member_add":
      case "group_member_remove": {
        const asked = args as { group: string; member: Group["members"][number]["member"] };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        const add = name === "group_member_add";
        if (add) {
          space.groupMemberAdds.push(asked);
          known.members = [
            ...known.members,
            {
              member: asked.member,
              ...(asked.member.kind === "bot" ? { added_by: account.id } : {}),
              role: "post" as const,
              ...(asked.member.kind === "bot" ? { subscription: "mentions" as const } : {}),
            },
          ];
          emit("neha.group.member_added", {
            group: known.id,
            member: asked.member,
            added_by: account.id,
          });
        } else {
          space.groupMemberRemoves.push(asked);
          known.members = known.members.filter(
            (member) =>
              member.member.kind !== asked.member.kind || member.member.id !== asked.member.id,
          );
          emit("neha.group.member_removed", {
            group: known.id,
            member: asked.member,
            removed_by: account.id,
          });
        }
        return {
          group: known.id,
          user: account.id,
        } satisfies CommandResultMap["group_member_remove"];
      }
      case "group_leave": {
        const asked = args as { group: string };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        space.groupLeaves.push(known.id);
        known.members = known.members.filter(
          (member) => member.member.kind !== "user" || member.member.id !== account.id,
        );
        emit("neha.group.member_removed", {
          group: known.id,
          member: { kind: "user", id: account.id },
          removed_by: account.id,
        });
        return { group: known.id, user: account.id } satisfies CommandResultMap["group_leave"];
      }
      case "group_delete": {
        const asked = args as { group: string };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        space.groupDeletes.push(known.id);
        space.groups = space.groups.filter((group) => group.id !== known.id);
        space.groupMessages = space.groupMessages.filter((message) => message.chat !== known.id);
        space.groupApprovals = space.groupApprovals.filter((card) =>
          "conversation" in card ? card.conversation !== known.id : card.chat !== known.id,
        );
        emit("neha.group.deleted", {
          group: known.id,
          deleted_by: account.id,
          members: known.members.flatMap((member) =>
            member.member.kind === "user" ? [member.member.id] : [],
          ),
        });
        return {
          group: known.id,
          deleted: true,
          user: account.id,
        } satisfies CommandResultMap["group_delete"];
      }
      case "conversation_read": {
        const asked = args as {
          conversation: string;
          thread?: string;
          from?: string;
          before_seq?: string;
          limit?: number;
          roots_only?: boolean;
          message?: string;
        };
        let snapshot = space.groupMessages.filter((message) => {
          if (message.chat !== asked.conversation) return false;
          if (asked.message !== undefined) return message.id === asked.message;
          if (asked.thread !== undefined) {
            return message.thread_id === asked.thread || message.id === asked.thread;
          }
          if (asked.roots_only) {
            return message.thread_id == null || message.thread_id === message.id;
          }
          return true;
        });
        if (asked.thread && space.threadReadDelay) await space.threadReadDelay();
        let hasMore = false;
        let olderCursor: string | undefined;
        if (asked.message === undefined) {
          const limit = Math.min(asked.limit ?? 50, 200);
          if (asked.from !== undefined) {
            const after = asked.from;
            snapshot = snapshot.filter((message) => compareSeq(message.seq, after) > 0);
            if (snapshot.length > limit) {
              hasMore = true;
              snapshot = snapshot.slice(0, limit);
            }
          } else {
            if (asked.before_seq !== undefined) {
              const before = asked.before_seq;
              snapshot = snapshot.filter((message) => compareSeq(message.seq, before) < 0);
            }
            if (snapshot.length > limit) {
              hasMore = true;
              snapshot = snapshot.slice(snapshot.length - limit);
              olderCursor = snapshot[0]?.seq;
            }
          }
        }
        return {
          messages: JSON.parse(JSON.stringify(snapshot)),
          has_more: hasMore,
          ...(olderCursor === undefined ? {} : { older_cursor: olderCursor }),
        } satisfies CommandResultMap["conversation_read"];
      }
      case "search": {
        const asked = args as { query: string };
        space.searches.push(asked as unknown as Record<string, unknown>);
        if (space.searchDelay) await space.searchDelay();
        return (space.searchAnswers[asked.query] ?? {
          groups: [],
        }) satisfies CommandResultMap["search"];
      }
      case "chat_read": {
        const asked = args as {
          chat: string;
          from?: string;
          before_seq?: string;
          limit?: number;
          message?: string;
        };
        // The answer describes the record as it was when the read was sent, so
        // a held answer can be overtaken by a live event a test fires while it
        // waits. Like the Space's JSON, each answer carries its own copies: a
        // page that keys rows by object identity must keep its own state
        // across a refresh that answers with the same record.
        let snapshot =
          asked.chat === space.chat.id ? [...space.messages] : [...space.otherMessages];
        if (asked.message !== undefined) {
          snapshot = snapshot.filter((message) => message.id === asked.message);
        }
        await space.chatDelay?.(asked.chat);
        let hasMore = false;
        let olderCursor: string | undefined;
        if (asked.message === undefined) {
          const limit = Math.min(asked.limit ?? 50, 200);
          if (asked.from !== undefined) {
            const after = asked.from;
            snapshot = snapshot.filter((message) => compareSeq(message.seq, after) > 0);
            if (snapshot.length > limit) {
              hasMore = true;
              snapshot = snapshot.slice(0, limit);
            }
          } else {
            if (asked.before_seq !== undefined) {
              const before = asked.before_seq;
              snapshot = snapshot.filter((message) => compareSeq(message.seq, before) < 0);
            }
            if (snapshot.length > limit) {
              hasMore = true;
              snapshot = snapshot.slice(snapshot.length - limit);
              olderCursor = snapshot[0]?.seq;
            }
          }
        }
        return {
          messages: JSON.parse(JSON.stringify(snapshot)),
          has_more: hasMore,
          ...(olderCursor === undefined ? {} : { older_cursor: olderCursor }),
        } satisfies CommandResultMap["chat_read"];
      }
      case "file_list":
        return [...space.files] satisfies CommandResultMap["file_list"];
      case "page_show": {
        const asked = args as { page: string };
        space.pageShows.push(asked.page);
        const known = space.pages.find((page) => page.id === asked.page);
        // A Page the caller may not read and a Page that does not exist get the
        // same refusal, as the Space answers both.
        if (!known || space.pagePrivate[asked.page] === true) {
          throw refuseCommand("not_found", "no such Page");
        }
        return copyPage(known) satisfies CommandResultMap["page_show"];
      }
      case "page_library": {
        const asked = args as { bot: string };
        if (space.pageLibraryDelay) await space.pageLibraryDelay();
        const pages: PageSummary[] = space.pages
          .filter((page) => page.bot === asked.bot && space.pagePrivate[page.id] !== true)
          .map((page) => ({
            id: page.id,
            chat: page.chat,
            title: page.title,
            current_version: page.current_version,
            owner: page.owner,
            bot: page.bot,
            access: page.access,
            shared: page.owner !== space.account.id,
            updated: page.updated,
          }));
        // The Space answers only the Files this Bot delivered in Chats the
        // caller may read; the fake Space's Chats are all the caller's own.
        const files = space.files.filter(
          (file) => file.author.kind === "bot" && file.author.id === asked.bot,
        );
        // The Space names only the pins whose item the caller may still read.
        const pins = (space.libraryPins[`${space.account.id}:${asked.bot}`] ?? []).filter((pin) =>
          pin.item_kind === "page"
            ? pages.some((page) => page.id === pin.item_id)
            : files.some((file) => file.id === pin.item_id),
        );
        const answer: PageLibraryView = { bot: asked.bot, pages, files, pins };
        return answer satisfies CommandResultMap["page_library"];
      }
      case "library_pin_set": {
        const asked = args as {
          scope: string;
          item_kind: LibraryPinKind;
          item_id: string;
          pinned: boolean;
        };
        if (space.refuse.library_pin_set) throw space.refuse.library_pin_set;
        space.libraryPinSets.push({ ...asked });
        const bots = [space.bot, space.otherBot, ...space.extraBots];
        const botScope = bots.some((bot) => bot.id === asked.scope);
        const boardScope = space.boards.some((board) => board.board === asked.scope);
        if (!botScope && !boardScope) throw refuseCommand("not_found", "no such Library");
        const key = `${space.account.id}:${asked.scope}`;
        const current = space.libraryPins[key] ?? [];
        if (asked.pinned) {
          // Pinning names an item the caller may read in that Library; unpinning
          // always works, even for an item that is gone.
          const library = space.boardLibraries[asked.scope];
          const visible = botScope
            ? asked.item_kind === "page"
              ? space.pages.some(
                  (page) =>
                    page.id === asked.item_id &&
                    page.bot === asked.scope &&
                    space.pagePrivate[page.id] !== true,
                )
              : space.files.some(
                  (file) =>
                    file.id === asked.item_id &&
                    file.author.kind === "bot" &&
                    file.author.id === asked.scope,
                )
            : asked.item_kind === "page"
              ? (library?.pages.some((page) => page.id === asked.item_id) ?? false)
              : (library?.files.some((file) => file.id === asked.item_id) ?? false);
          if (!visible) throw refuseCommand("not_found", "no such item in this Library");
          if (current.length >= 50) {
            throw refuseCommand("invalid_argument", "a reader may pin 50 items in one Library");
          }
          if (
            !current.some(
              (pin) => pin.item_kind === asked.item_kind && pin.item_id === asked.item_id,
            )
          ) {
            space.libraryPins[key] = [
              ...current,
              { item_kind: asked.item_kind, item_id: asked.item_id },
            ];
          }
        } else {
          space.libraryPins[key] = current.filter(
            (pin) => pin.item_kind !== asked.item_kind || pin.item_id !== asked.item_id,
          );
        }
        return {
          user: space.account.id,
          scope: asked.scope,
          item_kind: asked.item_kind,
          item_id: asked.item_id,
          pinned: asked.pinned,
        } satisfies CommandResultMap["library_pin_set"];
      }
      case "page_rename": {
        const asked = args as { page: string; title: string };
        space.pageRenames.push(asked);
        const known = space.pages.find((page) => page.id === asked.page);
        if (!known || known.owner !== space.account.id) {
          throw refuseCommand("not_found", "no such Page");
        }
        const title = asked.title.trim();
        if (title === "") throw refuseCommand("invalid_argument", "a Page needs a title");
        space.pages = space.pages.map((page) =>
          page.id === known.id ? { ...page, title, updated: "2026-01-01T00:00:02.000Z" } : page,
        );
        emit("neha.page.renamed", { page: known.id, title });
        const next = space.pages.find((page) => page.id === known.id);
        if (!next) throw refuseCommand("not_found", "no such Page");
        return { ...copyPage(next), user: account.id } satisfies CommandResultMap["page_rename"];
      }
      case "page_sharing": {
        const asked = args as { page: string; access: PageAccess };
        space.pageSharings.push(asked);
        const known = space.pages.find((page) => page.id === asked.page);
        if (!known || known.owner !== space.account.id) {
          throw refuseCommand("not_found", "no such Page");
        }
        if (asked.access.kind === "people" && asked.access.users.length === 0) {
          throw refuseCommand("invalid_argument", "a Page shared with People names someone");
        }
        const previous = known.access;
        space.pages = space.pages.map((page) =>
          page.id === known.id
            ? { ...page, access: asked.access, updated: "2026-01-01T00:00:02.000Z" }
            : page,
        );
        emit("neha.page.access.changed", {
          page: known.id,
          previous,
          access: asked.access,
        });
        const next = space.pages.find((page) => page.id === known.id);
        if (!next) throw refuseCommand("not_found", "no such Page");
        return { ...copyPage(next), user: account.id } satisfies CommandResultMap["page_sharing"];
      }
      case "page_delete": {
        const asked = args as { page: string };
        space.pageDeletes.push(asked.page);
        const known = space.pages.find((page) => page.id === asked.page);
        if (!known || known.owner !== space.account.id) {
          throw refuseCommand("not_found", "no such Page");
        }
        space.pages = space.pages.filter((page) => page.id !== known.id);
        emit("neha.page.deleted", { page: known.id, access: known.access });
        return { page: known.id, user: account.id } satisfies CommandResultMap["page_delete"];
      }
      case "page_public_link_enable":
      case "page_public_link_revoke": {
        const asked = args as { page: string };
        const known = space.pages.find((page) => page.id === asked.page);
        if (!known || known.owner !== space.account.id) {
          throw refuseCommand("not_found", "no such Page");
        }
        return {
          ...copyPage(known),
          user: account.id,
        } satisfies CommandResultMap["page_public_link_enable"];
      }
      case "approval_list": {
        // Like the Space's JSON, each answer carries its own copies, and names
        // only the approvals the User may still answer: the asked Chat's, or
        // every Chat's when the call names none.
        const asked = args as { chat?: string };
        if (approvalGate) await approvalGate;
        const chatCards = space.approvals
          .filter((approval) => asked.chat === undefined || approval.chat === asked.chat)
          .map((approval) => ({ ...approval }));
        const groupCards = space.groupApprovals
          .filter((approval) =>
            asked.chat === undefined
              ? true
              : "conversation" in approval
                ? approval.conversation === asked.chat
                : approval.chat === asked.chat,
          )
          .map((approval) => ({ ...approval }));
        return [...chatCards, ...groupCards] satisfies CommandResultMap["approval_list"];
      }
      case "question_list": {
        const asked = args as { conversation: string };
        if (questionGate) await questionGate;
        return JSON.parse(
          JSON.stringify(
            space.questions.filter((question) => question.chat === asked.conversation),
          ),
        ) satisfies CommandResultMap["question_list"];
      }
      case "computer_list":
        return space.computers.map((known) => ({
          ...known,
        })) satisfies CommandResultMap["computer_list"];
      case "computer_capabilities": {
        const used = space.computers.filter(
          (known) => known.owner === space.account.id && known.kind === "hosted" && !known.space,
        ).length;
        const space_used = space.computers.filter(
          (known) => known.kind === "hosted" && !known.space,
        ).length;
        return {
          ...space.computersCapability,
          used,
          space_used,
        } satisfies CommandResultMap["computer_capabilities"];
      }
      case "computer_admin_inventory": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin lists managed Computers",
          );
        }
        const computers = space.computersCapability.desktops
          ? space.adminComputers.map((known) => ({
              ...known,
              bots: known.bots.map((bot) => ({ ...bot })),
            }))
          : [];
        return { computers } satisfies CommandResultMap["computer_admin_inventory"];
      }
      case "computer_admin_stop": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin stops managed Computers",
          );
        }
        if (!space.computersCapability.desktops) {
          throw refuseCommand("invalid_argument", "this Space does not run managed Computers");
        }
        if (space.computersCapability.always_on) {
          throw refuseCommand("invalid_argument", "this Space keeps Desktops awake");
        }
        const asked = args as { computer: string };
        const known = space.adminComputers.find((entry) => entry.id === asked.computer);
        if (known === undefined) throw refuseCommand("not_found", "no such Computer");
        known.online = false;
        known.starting = false;
        known.asleep = true;
        space.adminStops.push(asked.computer);
        return {
          computer: { ...(space.computers.find((entry) => entry.id === known.id) ?? computer) },
        } satisfies CommandResultMap["computer_admin_stop"];
      }
      case "computer_wake": {
        const asked = args as { computer: string };
        if (!space.computersCapability.desktops) {
          throw refuseCommand("invalid_argument", "this Space does not run managed Desktops");
        }
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerWakes.push(asked.computer);
        known.asleep = false;
        known.starting = true;
        known.online = false;
        const admin = space.adminComputers.find((entry) => entry.id === known.id);
        if (admin) {
          admin.asleep = false;
          admin.starting = true;
          admin.online = false;
        }
        return { computer: { ...known } } satisfies CommandResultMap["computer_wake"];
      }
      case "computer_stop": {
        const asked = args as { computer: string };
        if (!space.computersCapability.desktops) {
          throw refuseCommand("invalid_argument", "this Space does not run managed Desktops");
        }
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerStops.push(asked.computer);
        known.asleep = true;
        known.starting = false;
        known.online = false;
        const admin = space.adminComputers.find((entry) => entry.id === known.id);
        if (admin) {
          admin.asleep = true;
          admin.starting = false;
          admin.online = false;
        }
        return { computer: { ...known } } satisfies CommandResultMap["computer_stop"];
      }
      case "computer_delete": {
        const asked = args as { computer: string };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerDeletes.push(asked.computer);
        space.computers = space.computers.filter((entry) => entry.id !== asked.computer);
        space.adminComputers = space.adminComputers.filter((entry) => entry.id !== asked.computer);
        return {
          computer: asked.computer,
          owner: known.owner,
        } satisfies CommandResultMap["computer_delete"];
      }
      case "computer_ssh_probe": {
        // The first probe reports the host key and no credential; the second
        // carries the chosen credential and reports the sign-in.
        const asked = args as ComputerSshProbe;
        space.sshProbes.push(asked);
        if (space.sshProbeReply !== null) return { ...space.sshProbeReply };
        const answered: SshProbeResult = {
          reachable: true,
          host_key_fingerprint: "SHA256:ZmFrZS1ob3N0LWtleS1maW5nZXJwcmludA",
          key_type: "ssh-ed25519",
          methods: ["publickey", "password"],
          auth_ok: asked.auth !== null && asked.auth !== undefined,
          sftp_ok: asked.auth !== null && asked.auth !== undefined,
          ...(asked.auth === null || asked.auth === undefined ? {} : { default_cwd: "/srv/app" }),
        };
        return answered satisfies CommandResultMap["computer_ssh_probe"];
      }
      case "computer_ssh_create": {
        const asked = args as ComputerSshCreate;
        space.sshCreates.push(asked);
        const created: Computer = {
          id: `p${space.computers.length + 10}`,
          owner: "u1",
          kind: "ssh",
          online: true,
          workspace: asked.workspace ?? "",
          name: asked.name,
          sharing: asked.sharing,
          space: false,
          screen: false,
          app_control: false,
          permissions: [],
          asleep: false,
          starting: false,
          supports_grants: false,
          supports_full_access: false,
          supports_cwd: true,
          path_style: "posix",
          sandboxed: false,
          ssh: {
            host: asked.host,
            port: asked.port,
            username: asked.username,
            host_key_fingerprint: asked.host_key_fingerprint,
            auth_kind: "private_key" in asked.auth ? "private_key" : "password",
            read_only: asked.read_only,
          },
          ssh_status: "ready",
        };
        space.computers = [...space.computers, created];
        emit("neha.computer.created", {
          computer: created.id,
          owner: created.owner,
          kind: created.kind,
          workspace: created.workspace,
          name: created.name,
          sharing: created.sharing,
          space: created.space,
          ssh: created.ssh,
        });
        return { ...created } satisfies CommandResultMap["computer_ssh_create"];
      }
      case "computer_ssh_update": {
        const asked = args as ComputerSshUpdate;
        space.sshUpdates.push(asked);
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        if (asked.name !== null && asked.name !== undefined) known.name = asked.name;
        if (asked.sharing !== null && asked.sharing !== undefined) known.sharing = asked.sharing;
        if (asked.workspace !== null && asked.workspace !== undefined) {
          known.workspace = asked.workspace;
        }
        if (known.ssh !== null && known.ssh !== undefined) {
          if (asked.read_only !== null && asked.read_only !== undefined) {
            known.ssh.read_only = asked.read_only;
          }
          if (asked.host !== null && asked.host !== undefined) known.ssh.host = asked.host;
          if (asked.port !== null && asked.port !== undefined) known.ssh.port = asked.port;
          if (asked.username !== null && asked.username !== undefined) {
            known.ssh.username = asked.username;
          }
          if (asked.host_key_fingerprint !== null && asked.host_key_fingerprint !== undefined) {
            known.ssh.host_key_fingerprint = asked.host_key_fingerprint;
          }
          if (asked.auth !== null && asked.auth !== undefined) {
            known.ssh.auth_kind = "private_key" in asked.auth ? "private_key" : "password";
          }
          if (
            (asked.host !== null && asked.host !== undefined) ||
            (asked.port !== null && asked.port !== undefined)
          ) {
            known.ssh_status = "ready";
          }
        }
        emit("neha.computer.updated", {
          computer: known.id,
          sharing: known.sharing,
          ...(known.ssh === null || known.ssh === undefined ? {} : { ssh: known.ssh }),
        });
        if (asked.name !== null && asked.name !== undefined) {
          emit("neha.computer.renamed", { computer: known.id, name: known.name });
        }
        return { ...known } satisfies CommandResultMap["computer_ssh_update"];
      }
      case "computer_create": {
        // A Space names the Hosted Computer it now holds and writes it to the
        // record, so the page hears about its own write.
        const asked = args as { name: string; sharing: Computer["sharing"] };
        space.computerCreates.push(asked);
        const created: Computer = {
          // An id the paired Computers do not carry, so a created Computer is
          // never mistaken for one the machine paired.
          id: `p${space.computers.length + 10}`,
          owner: "u1",
          kind: "hosted",
          online: !space.computersCapability.desktops,
          workspace: `/hosted/${asked.name}`,
          name: asked.name,
          sharing: asked.sharing,
          space: false,
          screen: true,
          app_control: false,
          permissions: [],
          asleep: space.computersCapability.desktops,
          starting: false,
          supports_grants: false,
          supports_full_access: false,
          supports_cwd: false,
          path_style: "posix" as const,
          sandboxed: true,
        };
        space.computers = [...space.computers, created];
        space.adminComputers = [
          ...space.adminComputers,
          {
            id: created.id,
            owner: created.owner,
            owner_name: space.account.display_name,
            name: created.name,
            space: created.space,
            online: created.online,
            screen: created.screen,
            asleep: created.asleep,
            starting: created.starting,
            bots: [],
          },
        ];
        emit("neha.computer.created", {
          computer: created.id,
          owner: created.owner,
          kind: created.kind,
          workspace: created.workspace,
          name: created.name,
          sharing: created.sharing,
          space: created.space,
        });
        return { ...created } satisfies CommandResultMap["computer_create"];
      }
      case "computer_add": {
        // A paired Local Computer joins the list offline until its daemon
        // answers; the owner's Primary Bot is granted in the same step.
        const asked = args as { code: string };
        space.computerAdds.push(asked);
        const primary = primaryBotId();
        const id = `p${space.computers.length + 20}`;
        const created: Computer = {
          id,
          owner: space.account.id,
          kind: "local",
          online: false,
          workspace: `/paired/${asked.code}`,
          name: "Paired Computer",
          sharing: "shared",
          space: false,
          screen: false,
          app_control: false,
          permissions: [],
          asleep: false,
          starting: false,
          supports_grants: true,
          supports_full_access: true,
          supports_cwd: true,
          path_style: "posix" as const,
          sandboxed: true,
          paired: true,
          granted_bots: primary !== null && botFor(primary).computer !== id ? [primary] : [],
        };
        space.computers = [...space.computers, created];
        emit("neha.computer.created", {
          computer: created.id,
          owner: created.owner,
          kind: created.kind,
          workspace: created.workspace,
          name: created.name,
          sharing: created.sharing,
          space: created.space,
        });
        return { ...created } satisfies CommandResultMap["computer_add"];
      }
      case "computer_update": {
        const asked = args as {
          computer: string;
          sharing?: Computer["sharing"] | null;
          workspace?: string | null;
          screen_geometry?: Computer["screen_geometry"];
        };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw new Error("the fake Space has no such Computer");
        space.computerUpdates.push(asked);
        const changed: Record<string, unknown> = {};
        if (asked.sharing !== undefined && asked.sharing !== null) {
          known.sharing = asked.sharing;
          changed.sharing = known.sharing;
        }
        if (typeof asked.workspace === "string") {
          if (known.owner !== space.account.id) {
            throw refuseCommand(
              "not_found",
              "the fake Space has no such Computer for this account",
            );
          }
          if (known.kind === "hosted") {
            throw refuseCommand(
              "invalid_argument",
              "only a Local or SSH Computer changes its working directory",
            );
          }
          if (known.kind === "local" && !known.online) {
            throw refuseCommand(
              "invalid_argument",
              "This computer is offline. Connect it before changing its working directory.",
            );
          }
          known.workspace = asked.workspace;
          changed.workspace = known.workspace;
        }
        if (asked.screen_geometry !== undefined && asked.screen_geometry !== null) {
          known.screen_geometry = asked.screen_geometry;
          changed.screen_geometry = known.screen_geometry;
        }
        emit("neha.computer.updated", {
          computer: known.id,
          sharing: known.sharing,
          ...changed,
        });
        return { ...known } satisfies CommandResultMap["computer_update"];
      }
      case "computer_execution_policy_set": {
        const asked = args as { computer: string; policy: LocalExecutionPolicy };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerPolicies.push(asked);
        known.execution_policy = asked.policy;
        emit("neha.computer.execution_policy", {
          computer: known.id,
          policy: asked.policy,
        });
        return { ...known } satisfies CommandResultMap["computer_execution_policy_set"];
      }
      case "computer_rename": {
        const asked = args as { computer: string; name: string };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerRenames.push(asked);
        known.name = asked.name;
        const admin = space.adminComputers.find((entry) => entry.id === known.id);
        if (admin) admin.name = asked.name;
        emit("neha.computer.renamed", { computer: known.id, name: known.name });
        return { ...known } satisfies CommandResultMap["computer_rename"];
      }
      case "bot_show": {
        const asked = args as { bot: string };
        const answer = () => {
          const known = botFor(asked.bot);
          if (!canUseBot(known)) {
            throw refuseCommand("not_found", "no such Bot");
          }
          const own = space.chats.find(
            (entry) => entry.bot === known.id && entry.owner === space.account.id,
          );
          const computer = computerFor(known.computer);
          return {
            bot: viewerBot(known),
            computer: {
              ...computer,
              // A Bot the caller does not own keeps its Computer kind, but not
              // the owner's local path.
              ...(known.owner === space.account.id ? {} : { workspace: "" }),
            },
            // The caller's Chat, or null for an allowed User who has none yet.
            chat: own ? project(own) : null,
          } satisfies CommandResultMap["bot_show"];
        };
        if (botShowGate) {
          if (botShowSnapshot) {
            const snapshot = answer();
            await botShowGate;
            return snapshot;
          }
          await botShowGate;
        }
        return answer();
      }
      case "bot_sharing": {
        // Only the owner changes a Bot's access. The answer is the Bot as its
        // owner sees it, and the record says who may use it from now on.
        const asked = args as { bot: string; access: BotAccess };
        const known = botFor(asked.bot);
        if (known.owner !== space.account.id) {
          throw refuseCommand("not_found", "no such Bot");
        }
        let access = asked.access;
        if (access.kind === "named") {
          // The owner always may use the Bot, so it is never named; the Space
          // records the Users sorted and without duplicates.
          const users = [...new Set(access.users.filter((id) => id !== known.owner))].sort();
          if (users.length === 0) {
            throw refuseCommand("invalid_argument", "a named access names a User");
          }
          access = { kind: "named", users };
        }
        space.sharings.push({ bot: known.id, access });
        known.access = access;
        emit("neha.bot.access.changed", { bot: known.id, access });
        return { ...viewerBot(known), user: account.id } satisfies CommandResultMap["bot_sharing"];
      }
      case "chat_open": {
        // The caller's own Chat with the Bot: answered as it already is, or
        // created on first open. A Bot the caller may not use does not exist.
        const asked = args as { bot: string };
        const known = botFor(asked.bot);
        if (!canUseBot(known)) {
          throw refuseCommand("not_found", "no such Bot");
        }
        space.chatOpens.push(known.id);
        const held = space.chats.find(
          (entry) => entry.bot === known.id && entry.owner === space.account.id,
        );
        if (held) {
          return {
            chat: project(held),
            user: space.account.id,
            created: false,
          } satisfies CommandResultMap["chat_open"];
        }
        const opened: Chat = {
          id: known.owner === space.account.id ? known.chat : `h-${known.id}-${space.account.id}`,
          owner: space.account.id,
          bot: known.id,
          status: "idle",
          active_run: null,
          plan: null,
        } as unknown as Chat;
        space.chats = [...space.chats, opened];
        emit("neha.chat.created", {
          chat: opened.id,
          owner: space.account.id,
          bot: known.id,
        });
        return {
          chat: project(opened),
          user: space.account.id,
          created: true,
        } satisfies CommandResultMap["chat_open"];
      }
      case "bot_create": {
        // A Bot answers with itself, its Computer, and its Chat, and the Space
        // records the create as its own two events, so the client hears about
        // its own write and reads the workspace again.
        const asked = args as {
          name?: string;
          computer?: string;
          picture?: Bot["picture"];
          instructions?: string;
          description?: string;
        };
        const name = (asked.name ?? "").trim();
        if (name === "") throw new Error("a Bot needs a name");
        const workspaceDir = derivedWorkspaceDir(name);
        if (createGate) await createGate;
        space.creates.push({
          name,
          ...(asked.computer === undefined ? {} : { computer: asked.computer }),
          ...(asked.instructions === undefined ? {} : { instructions: asked.instructions }),
          ...(asked.description === undefined ? {} : { description: asked.description }),
          ...(asked.picture === undefined ? {} : { picture: asked.picture }),
        });
        madeBots += 1;
        const id = `b-made-${madeBots}`;
        const chatId = `h-made-${madeBots}`;
        // A Bot that names no Computer joins the owner's Space Computer, which
        // every User receives; a named one is a Computer the User owns.
        const target =
          asked.computer === undefined
            ? hostedComputer
            : (computers.find((known) => known.id === asked.computer) ?? hostedComputer);
        const created: Bot = {
          id,
          owner: "u1",
          name,
          instructions: asked.instructions ?? null,
          description: asked.description ?? null,
          workspace_dir: workspaceDir,
          computer: target.id,
          chat: chatId,
          created: new Date().toISOString(),
          access: { kind: "owner_only" },
          manage_bots: false,
          full_access: false,
          grants: [],
          read_grants: [],
          computer_access: {},
          picture: asked.picture ?? null,
          thinking: null,
          model: null,
          response_mode: "mentions",
          usage: botUsageOf(),
          skills: [],
          mcps: [],
        };
        made[id] = created;
        // The Chat the events name, held as the list holds it: what the Space
        // projects it to be doing, which a test says and the record leaves
        // alone until a run event does.
        const opened = { id: chatId, owner: "u1", bot: id } as unknown as Chat;
        space.chats = [...space.chats, opened];
        emit("neha.bot.created", {
          bot: id,
          owner: "u1",
          name,
          computer: target.id,
          instructions: asked.instructions ?? null,
          ...(asked.description === undefined ? {} : { description: asked.description }),
          workspace_dir: workspaceDir,
          chat: chatId,
          picture: asked.picture,
          manage_bots: false,
        });
        emit("neha.chat.created", { chat: chatId, owner: "u1", bot: id });
        return {
          bot: {
            ...botView(created),
            picture: created.picture ?? { engine: "dice", colour: "green", value: 1 },
          },
          computer: { ...target },
          // The answer names the Chat by identity, the way the Space does: it
          // had not projected the Chat when it wrote the answer, so the Bot's
          // own answer is what projects it.
          chat: { id: chatId, owner: "u1", bot: id },
          user: account.id,
        } satisfies CommandResultMap["bot_create"];
      }
      case "bot_update": {
        // A Space answers with the Bot it now holds, and writes the change to
        // the record, so the page hears about its own write.
        const asked = args as Record<string, unknown> & { bot: string };
        space.updates.push(asked);
        const known = botFor(asked.bot);
        const changed: Record<string, unknown> = {};
        if (typeof asked.name === "string") {
          known.name = asked.name;
          // A rename is its own event, and it names the Bot and its new name.
          // What else changed travels as the Bot's own update.
          emit("neha.bot.renamed", { bot: known.id, name: asked.name });
        }
        if (typeof asked.instructions === "string") {
          known.instructions = asked.instructions;
          changed.instructions = known.instructions;
        }
        if (asked.clear_instructions === true) {
          known.instructions = null;
          changed.instructions = null;
        }
        if (typeof asked.description === "string") {
          known.description = asked.description;
          changed.description = known.description;
        }
        if (asked.clear_description === true) {
          known.description = null;
          changed.clear_description = true;
        }
        if (asked.picture !== undefined) {
          known.picture = asked.picture as Bot["picture"];
          changed.picture = known.picture;
        }
        if (Array.isArray(asked.grants)) {
          known.grants = [...(asked.grants as string[])];
          changed.grants = known.grants;
        }
        if (typeof asked.grant_add === "string" && !known.grants.includes(asked.grant_add)) {
          known.grants = [...known.grants, asked.grant_add].sort();
          changed.grants = known.grants;
        }
        if (typeof asked.grant_remove === "string") {
          known.grants = known.grants.filter((known2) => known2 !== asked.grant_remove);
          changed.grants = known.grants;
        }
        if (
          typeof asked.read_grant_add === "string" &&
          !(known.read_grants ?? []).includes(asked.read_grant_add)
        ) {
          known.read_grants = [...(known.read_grants ?? []), asked.read_grant_add].sort();
          changed.read_grants = known.read_grants;
        }
        if (typeof asked.read_grant_remove === "string") {
          known.read_grants = (known.read_grants ?? []).filter(
            (known2) => known2 !== asked.read_grant_remove,
          );
          changed.read_grants = known.read_grants;
        }
        if (typeof asked.full_access === "boolean") {
          known.full_access = asked.full_access;
          changed.full_access = asked.full_access;
        }
        if ("model" in asked) {
          known.model = (asked.model as string | null) ?? null;
          changed.model = known.model;
        }
        // Back to the Space's default is a field of its own, so an absent
        // Model or level never means it.
        if (asked.reset_model === true) {
          known.model = null;
          changed.model = null;
        }
        if ("thinking" in asked) {
          known.thinking = (asked.thinking as Bot["thinking"]) ?? null;
          changed.thinking = known.thinking;
        }
        if (asked.reset_thinking === true) {
          known.thinking = null;
          changed.thinking = null;
        }
        if (asked.response_mode === "mentions" || asked.response_mode === "all") {
          known.response_mode = asked.response_mode;
          changed.response_mode = asked.response_mode;
        }
        if (Object.keys(changed).length > 0) {
          emit("neha.bot.updated", { bot: known.id, ...changed });
        }
        return { ...botView(known), user: "u1" } satisfies CommandResultMap["bot_update"];
      }
      case "bot_delete": {
        const asked = args as { bot: string };
        const known = botFor(asked.bot);
        space.botDeletes.push(asked.bot);
        space.chats = space.chats.filter((chat) => chat.bot !== asked.bot);
        space.extraBots = space.extraBots.filter((bot) => bot.id !== asked.bot);
        if (space.primaryBot === asked.bot) space.primaryBot = null;
        space.pages = space.pages.filter((page) => page.bot !== asked.bot);
        const groups = space.groups.filter((group) =>
          group.members.some(
            (member) => member.member.kind === "bot" && member.member.id === asked.bot,
          ),
        );
        for (const group of groups) {
          group.members = group.members.filter(
            (member) => member.member.kind !== "bot" || member.member.id !== asked.bot,
          );
          group.deleted_bots = [
            ...(group.deleted_bots ?? []),
            { bot: asked.bot, name: known.name },
          ];
          emit("neha.group.member_removed", {
            group: group.id,
            member: { kind: "bot", id: asked.bot },
            removed_by: account.id,
          });
        }
        emit("neha.bot.deleted", {
          bot: asked.bot,
          deleted_by: account.id,
          groups: groups.map((group) => group.id),
        });
        return {
          bot: asked.bot,
          deleted: true,
          user: account.id,
        } satisfies CommandResultMap["bot_delete"];
      }
      case "bot_move": {
        const asked = args as { bot: string; computer: string };
        space.moves.push(asked);
        const known = botFor(asked.bot);
        const target = space.computers.find((entry) => entry.id === asked.computer);
        if (!target) throw new Error("the fake Space has no such Computer");
        const from = known.computer;
        known.computer = target.id;
        emit("neha.bot.moved", { bot: known.id, from, to: target.id });
        return {
          bot: botView(known),
          from: { ...computerFor(from) },
          to: { ...target },
        } satisfies CommandResultMap["bot_move"];
      }
      case "computer_reset": {
        const asked = args as { computer: string };
        space.resets.push(asked.computer);
        return {
          computer: asked.computer,
          bots: [],
          kind: "hosted",
          user: account.id,
        } satisfies CommandResultMap["computer_reset"];
      }
      case "computer_revoke": {
        const asked = args as { computer: string };
        space.revoked.push(asked.computer);
        const known = space.computers.find((entry) => entry.id === asked.computer) ?? computer;
        // Revocation withdraws the pairing credential, not the record: the
        // Computer keeps its Bots and Workspace but leaves the current list
        // until it pairs again.
        known.paired = false;
        known.online = false;
        return {
          ...known,
        } satisfies CommandResultMap["computer_revoke"];
      }
      case "rule_list": {
        const asked = args as { bot?: string };
        if (ruleGate && asked.bot === ruleGate.bot) await ruleGate.gate;
        // Like the Space's read, each row names the skill and the server the
        // record keeps by identifier, so a reader shows a name it can check
        // against its library. A rule whose skill or server is gone answers
        // null, which the client reads as the identifier.
        return space.rules
          .filter((known) => asked.bot === undefined || known.bot === asked.bot)
          .map((known) => ({
            ...known,
            ...(known.skill
              ? {
                  skill_name: space.skills.find((skill) => skill.id === known.skill)?.name ?? null,
                }
              : {}),
            ...(known.server
              ? {
                  server_name:
                    space.servers.find((server) => server.server === known.server)?.name ?? null,
                }
              : {}),
          })) satisfies CommandResultMap["rule_list"];
      }
      case "rule_add": {
        const asked = args as Record<string, unknown> & {
          bot: string;
          effect: Rule["effect"];
          tool: string;
        };
        space.ruleAdds.push(asked);
        const rule: Rule = {
          rule: `rule${space.rules.length + 1}`,
          bot: asked.bot,
          user: "u1",
          // The rule's cursor is the event's cursor, which `emit` writes next.
          seq: String(space.seq + 1),
          effect: asked.effect,
          tool: asked.tool,
          command_prefix: (asked.command_prefix as string | null) ?? null,
          path_prefix: (asked.path_prefix as string | null) ?? null,
          screen: false,
        };
        space.rules = [...space.rules, rule];
        emit("neha.rule.added", { rule: rule.rule, bot: rule.bot });
        return {
          rule: rule.rule,
          bot: rule.bot,
          user: rule.user ?? account.id,
          effect: rule.effect,
          tool: rule.tool ?? null,
          command_prefix: rule.command_prefix ?? null,
          path_prefix: rule.path_prefix ?? null,
          skill: rule.skill ?? null,
          skill_name: rule.skill_name ?? null,
          script: rule.script ?? null,
          server: rule.server ?? null,
          server_name: rule.server_name ?? null,
        } satisfies CommandResultMap["rule_add"];
      }
      case "rule_remove": {
        const asked = args as { rule: string };
        space.ruleRemoves.push(asked.rule);
        space.rules = space.rules.filter((known) => known.rule !== asked.rule);
        emit("neha.rule.removed", { rule: asked.rule });
        return { rule: asked.rule, user: account.id } satisfies CommandResultMap["rule_remove"];
      }
      case "memory_list": {
        const asked = args as { bot: string };
        const entries = (space.memories[asked.bot] ?? []).map((entry) => ({ ...entry }));
        // The room a kind uses is the size of its entries, as the Space counts
        // it, so removing one entry moves both the list and the capacity.
        const used: Record<MemoryKind, number> = { rule: 0, note: 0 };
        for (const entry of entries) used[entry.kind] += entry.size;
        const answer: MemoryList = { entries, used, limits: { ...space.memoryLimits } };
        // A held read keeps the answer it had when it was asked, so a test can
        // let a later read answer before an earlier one.
        if (holdingMemories) {
          let release!: () => void;
          const gate = new Promise<void>((resolve) => {
            release = resolve;
          });
          space.memoryHolds.push({ release });
          await gate;
        }
        return answer satisfies CommandResultMap["memory_list"];
      }
      case "memory_save": {
        const asked = args as {
          bot: string;
          kind: MemoryKind;
          scope: MemoryScope;
          scope_id?: string | null;
          text: string;
          replaces?: string;
        };
        space.memorySaves.push(asked);
        // One write replaces the entries it names and records the new one, the
        // way the Space's MemoryAdded event holds both in one step.
        const replaced = new Set(asked.replaces ? [asked.replaces] : []);
        const kept = (space.memories[asked.bot] ?? []).filter(
          (entry) => !replaced.has(entry.memory),
        );
        const memory = `mem${space.seq + 1}`;
        const entry: MemoryEntry = {
          memory,
          kind: asked.kind,
          scope: asked.scope,
          scope_id: asked.scope_id ?? null,
          author: account.id,
          author_bot: false,
          source: "c1",
          source_kind: "command",
          size: new TextEncoder().encode(asked.text).length,
          readable: true,
          removable: true,
          text: asked.text,
        };
        space.memories[asked.bot] = [...kept, entry];
        // The Space writes the entry to the record, so the page hears about its
        // own answer the way it hears about another client's.
        emit("neha.memory.added", { memory, bot: asked.bot });
        const remaining: Record<MemoryKind, number> = { ...space.memoryLimits };
        for (const known of space.memories[asked.bot] ?? []) remaining[known.kind] -= known.size;
        return {
          memory,
          kind: asked.kind,
          scope: asked.scope,
          scope_id: asked.scope_id ?? null,
          replaced: [...replaced],
          remaining,
          user: account.id,
        } satisfies CommandResultMap["memory_save"];
      }
      case "memory_remove": {
        const asked = args as { bot: string; memory: string };
        // The Space refuses an entry that belongs to another Bot, and names the
        // Bot the removal must fall under.
        const entries = space.memories[asked.bot] ?? [];
        if (!entries.some((entry) => entry.memory === asked.memory)) {
          throw new Error("no such memory entry");
        }
        space.memoryRemoves.push(asked);
        space.memories[asked.bot] = entries.filter((entry) => entry.memory !== asked.memory);
        // The Space writes the removal to the record, so the page hears about
        // its own answer the way it hears about another client's.
        emit("neha.memory.removed", { memory: asked.memory });
        return { memory: asked.memory, user: "u1" } satisfies CommandResultMap["memory_remove"];
      }
      case "vault_list":
      case "vault_set":
      case "vault_remove":
      case "vault_update":
      case "vault_replace":
      case "vault_submit":
      case "vault_submit_scoped":
      case "vault_decline":
        return vault.command(name, args);
      case "catalog_list":
      case "catalog_status":
      case "catalog_refresh":
      case "catalog_show":
      case "provider_preview":
      case "provider_add":
      case "provider_connect":
      case "provider_edit":
      case "provider_test":
      case "provider_update":
      case "provider_remove":
      case "provider_refresh":
      case "model_default":
      case "model_thinking_set":
      case "model_set":
      case "model_reset":
        return providerCommand(space, emit, ensureInitialBot, name, args);
      case "message_send": {
        if (sendGate) await sendGate;
        try {
          const sent = args as {
            chat: string;
            text: string;
            file?: string;
            files?: string[];
            mentions?: string[];
            all_bots?: boolean;
            reply_to?: string;
            in_flight_mode?: InFlightMode;
            app_context?: Array<{ message: string; text: string }>;
          };
          space.sent.push(sent);
          if (sent.app_context && sent.app_context.length > 0) {
            space.appContextsSent.push({ chat: sent.chat, entries: sent.app_context });
          }
          space.sends += 1;
          const group = space.groups.find((known) => known.id === sent.chat);
          const board = group ? undefined : space.boards.find((known) => known.board === sent.chat);
          if (group ?? board) {
            if (board?.archived) throw refuseCommand("conflict", "the Board is archived");
            const containerId = group ? group.id : board!.board;
            const members = group ? group.members : board!.members;
            const memberBots = members.flatMap((known) =>
              known.member.kind === "bot" ? [known.member.id] : [],
            );
            let targets = memberBots.filter((bot) => sent.mentions?.includes(bot));
            if (sent.all_bots) targets = memberBots;
            if (!sent.all_bots && (sent.mentions?.length ?? 0) === 0 && sent.reply_to) {
              const answered = space.groupMessages.find((message) => message.id === sent.reply_to);
              if (answered?.author.kind === "bot" && memberBots.includes(answered.author.id)) {
                targets = [answered.author.id];
              }
            }
            const runs = targets.map((bot, index) => ({
              bot,
              run: `r${space.sends}${index === 0 ? "" : `-${index + 1}`}`,
              position: index + 1,
            }));
            const message: Message & { files?: string[] } = {
              id: `gm${space.groupMessages.length + 1}`,
              chat: containerId,
              author: { kind: "user", id: account.id },
              acting: null,
              text: sent.text,
              at: "2026-01-01T00:00:00.000Z",
              seq: String(space.seq + 1),
              run: null,
              runs: runs.map((queued) => queued.run),
              mentions: sent.mentions ?? [],
              all_bots: sent.all_bots === true,
              reply_to: sent.reply_to ?? null,
              ...(sent.reply_to
                ? {
                    thread_id:
                      space.groupMessages.find((known) => known.id === sent.reply_to)?.thread_id ??
                      sent.reply_to,
                  }
                : {}),
              file: sent.file ?? null,
              files: sent.files ?? (sent.file ? [sent.file] : []),
            };
            space.groupMessages.push(message);
            recordGroupThread({ id: containerId }, message);
            for (const queued of runs) {
              space.runs[queued.run] = { status: "queued", position: queued.position };
              space.runConversations[queued.run] = containerId;
              space.runBots[queued.run] = queued.bot;
            }
            emit("neha.message.added", {
              chat: containerId,
              message: message.id,
              text: message.text,
              file: message.file,
              files: message.files,
              run: null,
              runs: message.runs,
              mentions: message.mentions,
              all_bots: message.all_bots,
              reply_to: message.reply_to,
              thread_id: message.thread_id,
            });
            if (sendAckGate) await sendAckGate;
            if (sendAckLost !== null) {
              const lost = sendAckLost;
              sendAckLost = null;
              throw lost;
            }
            return {
              message: message.id,
              sender: account.id,
              targets: runs.map((queued) => ({ kind: "queued", ...queued })),
            } satisfies CommandResultMap["message_send"];
          }
          const chatBot = space.chat.id === sent.chat ? space.bot.id : space.otherBot.id;
          // Steer mode joins the Chat's working Run: no new Run and no place.
          const workingRun = space.activeRuns[sent.chat];
          const working = workingRun ? space.runs[workingRun] : undefined;
          const mode = sent.in_flight_mode ?? space.inFlightMode;
          const steered = mode === "steer" && working?.status === "running";
          // A send never stops existing Runs. A queued Run joins the back of
          // the Bot's active queue, while working and waiting Runs continue.
          const run = steered ? null : `r${space.sends}`;
          // The place sits behind every Run its Bot has not finished.
          const active = Object.values(space.runs).filter(
            (known) => known.status === "queued" || known.status === "running",
          ).length;
          const position = steered ? null : active + 1;
          const message: Message & { files?: string[] } = {
            id: `m${space.messages.length + 1}`,
            chat: sent.chat,
            author: { kind: "user", id: "u1" },
            acting: null,
            text: sent.text,
            at: "2026-01-01T00:00:00.000Z",
            seq: "3",
            run,
            runs: run === null ? [] : [run],
            mentions: [],
            all_bots: false,
            file: sent.file ?? null,
            files: sent.files ?? (sent.file ? [sent.file] : []),
          };
          space.messages.push(message);
          if (run !== null && position !== null) {
            space.runs[run] = { status: "queued", position };
            space.runConversations[run] = sent.chat;
            space.runBots[run] = chatBot;
          }
          if (sendAckGate) await sendAckGate;
          if (sendAckLost !== null) {
            const lost = sendAckLost;
            sendAckLost = null;
            throw lost;
          }
          return {
            message: message.id,
            sender: account.id,
            targets: steered
              ? [{ kind: "steered" as const, bot: chatBot, run: workingRun ?? "" }]
              : [
                  {
                    kind: "queued" as const,
                    bot: chatBot,
                    run: run ?? "",
                    position: position ?? 0,
                  },
                ],
          } satisfies CommandResultMap["message_send"];
        } finally {
          space.sendsDone += 1;
        }
      }
      case "approval_decide": {
        const decided = args as {
          approval: string;
          allow: boolean;
          lasting: boolean;
          outgoing_draft?: OutgoingDraftValues;
        };
        space.decisions.push(decided);
        try {
          if (decideGate) await decideGate;
          const waiting = space.approvals.find((known) => known.approval === decided.approval);
          if (space.expiredCommands.includes("approval_decide"))
            return {
              approval: decided.approval,
              run: waiting?.run ?? "r0",
              user: account.id,
              status: "expired",
            } satisfies CommandResultMap["approval_decide"];
          if (waiting) space.approvals = space.approvals.filter((known) => known !== waiting);
          const groupCard = space.groupApprovals.find(
            (known) => known.approval === decided.approval,
          );
          const finalDraft = decided.allow
            ? (decided.outgoing_draft ?? waiting?.outgoing_draft?.values)
            : undefined;
          if (groupCard && "run" in groupCard) {
            space.groupApprovals = space.groupApprovals.map((known) =>
              known.approval === decided.approval
                ? {
                    ...known,
                    decided: decided.allow,
                    ...(finalDraft === undefined ? {} : { decided_outgoing_draft: finalDraft }),
                  }
                : known,
            );
          }
          // The Space writes the decision to the record, so the page hears
          // about its own answer the same way it hears about any other.
          emit("neha.approval.decided", {
            approval: decided.approval,
            run: waiting?.run ?? (groupCard && "run" in groupCard ? groupCard.run : "r0"),
            allow: decided.allow,
            lasting: decided.lasting,
            user: "u1",
            rule: null,
            ...(finalDraft === undefined ? {} : { outgoing_draft: finalDraft }),
          });
          return {
            approval: decided.approval,
            run: waiting?.run ?? (groupCard && "run" in groupCard ? groupCard.run : "r0"),
            user: account.id,
            status: decided.allow ? "allowed" : "denied",
          } satisfies CommandResultMap["approval_decide"];
        } finally {
          space.decidesDone += 1;
        }
      }
      case "question_decide": {
        const asked = args as { question: string; decision: QuestionDecision };
        space.questionDecisions.push(asked);
        const question = space.questions.find((known) => known.question === asked.question);
        if (space.expiredCommands.includes("question_decide"))
          return {
            question: asked.question,
            run: question?.run ?? "r0",
            user: account.id,
            status: "expired",
          } satisfies CommandResultMap["question_decide"];
        space.questions = space.questions.map((known) =>
          known.question === asked.question ? { ...known, decision: asked.decision } : known,
        );
        emit("neha.question.decided", {
          question: asked.question,
          run: question?.run ?? "r0",
          user: account.id,
          decision: asked.decision,
        });
        return {
          question: asked.question,
          run: question?.run ?? "r0",
          user: account.id,
        } satisfies CommandResultMap["question_decide"];
      }
      case "run_stop": {
        const stopped = args as { run: string };
        space.stoppedRuns.push(stopped.run);
        const known = space.runs[stopped.run] ?? { status: "succeeded" };
        if (known.status === "cancelled") {
          return { run: stopped.run, status: "cancelled" } satisfies CommandResultMap["run_stop"];
        }
        if (known.status === "succeeded" || known.status === "failed") {
          throw new Error("the run already finished; there is nothing to stop");
        }
        known.status = "cancelled";
        delete known.approval;
        space.approvals = space.approvals.filter((approval) => approval.run !== stopped.run);
        // A stop answers every action the Run never finished as unknown, then
        // ends the Run, in one transaction.
        const ends: StopEndEvent[] = [];
        for (const action of known.actions ?? []) {
          if (action.status !== "running") continue;
          action.status = "unknown";
          ends.push({
            kind: "neha.action.finished",
            data: {
              run: stopped.run,
              step: action.step,
              action: action.id,
              tool: action.tool,
              status: "unknown",
              error: null,
              image: null,
            },
          });
        }
        ends.push({
          kind: "neha.run.finished",
          data: {
            run: stopped.run,
            status: "cancelled",
            reply: null,
            usage: null,
            error: null,
          },
        });
        if (holdStopEvent) heldStopEnds.push(...ends);
        else
          for (const event of ends) {
            emit(event.kind, event.data);
            // The record delivers one event at a time; let the page apply one
            // before the next, as it does for separate frames.
            await Promise.resolve();
          }
        return { run: stopped.run, status: "cancelled" } satisfies CommandResultMap["run_stop"];
      }
      case "takeover_decide": {
        const decided = args as { run: string; request: string; take_control: boolean };
        space.takeovers.push(decided);
        const hold = space.takeoverDelay;
        if (hold) await hold();
        const override = space.takeoverReply;
        if (override) {
          return {
            run: decided.run,
            user: "u1",
            ...override,
            run_status: override.run_status as RunStatus | undefined,
          } satisfies CommandResultMap["takeover_decide"];
        }
        const current = space.waiting[decided.run];
        if (decided.take_control) {
          // Accepting records the answer and keeps the request apparent; the
          // claim, which this fake Space does not model, would convert it.
          const waiting: RunWait = {
            reason: "takeover",
            text: current?.text ?? null,
            answer: "take_control",
            request: current?.request ?? decided.request,
          };
          space.waiting[decided.run] = waiting;
          return {
            run: decided.run,
            user: "u1",
            status: "taking_control",
            run_status: "waiting" as const,
            waiting,
          } satisfies CommandResultMap["takeover_decide"];
        }
        // Not now (or a withdrawal) ends the request and the Run continues.
        delete space.waiting[decided.run];
        return {
          run: decided.run,
          user: "u1",
          status: "declined",
          run_status: "running" as const,
          waiting: null,
        } satisfies CommandResultMap["takeover_decide"];
      }
      case "run_show": {
        const requested = (args as { run: string }).run;
        space.runShows.push(requested);
        const known = space.runs[requested] ?? { status: "succeeded" };
        const usageSeq =
          known.usage_seq === null
            ? null
            : (known.usage_seq ?? (known.usage == null ? "0" : String(space.seq)));
        const hold = space.runHolds[requested];
        if (hold) await hold.gate;
        return {
          id: requested,
          chat: space.runConversations[requested] ?? space.chat.id,
          bot: space.runBots[requested] ?? space.bot.id,
          acting: "u1",
          command: "c1",
          message: "m1",
          status: known.status,
          quiet: known.quiet ?? false,
          seq: "4",
          origin: "user",
          delivered: false,
          vault_request: null,
          question: null,
          cwd: null,
          once_grant: null,
          position: known.position,
          approval: known.status === "waiting" ? (known.approval ?? null) : null,
          reply: null,
          error: known.error ?? null,
          usage: known.usage ?? null,
          usage_seq: usageSeq ?? "0",
          steps: (known.steps ?? []).map((step) => ({ ...step, usage: step.usage ?? null })),
          actions: (known.actions ?? []).map((action) => ({
            ...action,
            server: action.server ?? undefined,
            computer: action.computer ?? undefined,
            status: action.status as ActionStatus,
            arguments: action.arguments ?? {},
            truncated: false,
            omitted_bytes: 0,
            output: null,
          })),
          plan: known.plan ?? [],
          waiting: space.waiting[requested] ?? null,
        } satisfies CommandResultMap["run_show"];
      }
      case "run_list": {
        const asked = args as {
          bot?: string;
          chat?: string;
          thread?: string;
          before_seq?: string;
          limit?: number;
        };
        const cursor = asked.before_seq ?? "";
        if (space.runListPages[cursor])
          return space.runListPages[cursor] satisfies CommandResultMap["run_list"];
        const runs = space.runList
          .filter((entry) => asked.bot === undefined || entry.bot === asked.bot)
          .filter((entry) => asked.chat === undefined || entry.chat === asked.chat)
          .filter((entry) => asked.thread === undefined || entry.chat === asked.thread)
          .slice(0, asked.limit ?? 20);
        return {
          runs,
          ...(cursor === "" && space.runListNextCursor !== null
            ? { next_cursor: space.runListNextCursor }
            : {}),
        } satisfies CommandResultMap["run_list"];
      }
      case "run_trace": {
        const asked = args as { run: string };
        const answer = space.runTraces[asked.run];
        if (!answer) throw refuseCommand("not_found", "no such Run");
        return answer satisfies CommandResultMap["run_trace"];
      }
      case "run_item_detail": {
        const asked = args as RunItemDetail;
        const id = asked.target.kind === "step" ? asked.target.step : asked.target.action;
        const answer = space.runItemDetails[`${asked.run}:${asked.target.kind}:${id}`];
        if (!answer) throw refuseCommand("not_found", "no such Run item");
        return answer satisfies CommandResultMap["run_item_detail"];
      }
      case "mcp_list": {
        const snapshot = space.servers.map((server) => ({ ...server }));
        if (listGate) await listGate;
        return snapshot satisfies CommandResultMap["mcp_list"];
      }
      case "mcp_tools": {
        const asked = args as { server: string };
        const known = space.servers.find((server) => server.server === asked.server);
        if (!known) throw refuseCommand("not_found", "no such MCP server");
        if (!known.connected) {
          return {
            server: known.server,
            connected: false,
            tools: [],
            reason: known.reason ?? "failed",
          } satisfies CommandResultMap["mcp_tools"];
        }
        const tools =
          space.mcpTools[known.server] ??
          (known.server === "s1"
            ? [{ name: "search", description: "Search the web." }]
            : known.server === "s3"
              ? [{ name: "write_report", description: "Write the weekly report." }]
              : []);
        return {
          server: known.server,
          connected: true,
          tools: tools.map((tool) => ({ ...tool })),
        } satisfies CommandResultMap["mcp_tools"];
      }
      case "mcp_app_call": {
        const asked = args as {
          message: string;
          tool: string;
          arguments?: unknown;
          confirmed?: boolean;
        };
        const call = {
          message: asked.message,
          tool: asked.tool,
          arguments: asked.arguments ?? {},
          ...(asked.confirmed ? { confirmed: true } : {}),
        };
        space.mcpAppCalls.push(call);
        if (space.mcpAppCallReply !== null)
          return space.mcpAppCallReply satisfies CommandResultMap["mcp_app_call"];
        return {
          status: "ok",
          result: { content: [{ type: "text", text: `${asked.tool} ran` }] },
        } satisfies CommandResultMap["mcp_app_call"];
      }
      case "mcp_app_resource": {
        const asked = args as { message: string; uri: string };
        space.mcpAppResources.push({ message: asked.message, uri: asked.uri });
        if (space.mcpAppResourceReply !== null)
          return space.mcpAppResourceReply satisfies CommandResultMap["mcp_app_resource"];
        return {
          status: "ok",
          result: {
            contents: [{ uri: asked.uri, mimeType: "text/html", text: "<p>app</p>" }],
          },
        } satisfies CommandResultMap["mcp_app_resource"];
      }
      case "mcp_add": {
        const asked = args as {
          name: string;
          url: string;
          scope: "space" | "user";
          credential?: string;
        };
        space.sent.push(asked);
        const existing = space.servers.find(
          (server) =>
            asked.scope === "space" &&
            server.name === asked.name &&
            (asked.url === "" || server.url === asked.url),
        );
        if (existing) {
          space.servers = space.servers.map((server) =>
            server.server === existing.server
              ? { ...server, connected: true, credential: "space", reason: undefined }
              : server,
          );
          return {
            server: existing.server,
            name: existing.name,
            url: existing.url ?? "",
            scope: existing.scope,
            user: account.id,
            by: account.id,
            connected: true,
          } satisfies CommandResultMap["mcp_add"];
        }
        const connected = asked.credential !== undefined;
        const added: McpServer = {
          server: nextServerId(),
          name: asked.name,
          transport: "streamable-http",
          url: asked.url,
          scope: asked.scope,
          user: asked.scope === "user" ? account.id : null,
          by: account.id,
          by_name: account.display_name,
          connected,
          credential:
            asked.credential === undefined ? "none" : asked.scope === "user" ? "user" : "space",
          ...(connected ? {} : { reason: "auth_required" as const }),
        };
        space.servers = [...space.servers, added];
        return {
          server: added.server,
          name: added.name,
          url: added.url ?? "",
          scope: added.scope,
          user: account.id,
          by: account.id,
          connected,
        } satisfies CommandResultMap["mcp_add"];
      }
      case "mcp_connect": {
        const asked = args as { server: string; credential?: string };
        space.sent.push(asked);
        if (asked.credential === undefined || asked.credential === "") {
          throw refuseCommand("invalid_argument", "a credential is required");
        }
        // The caller's credential is personal: a Space server keeps its own
        // credential too, while a User's server has only this one.
        space.servers = space.servers.map((server) =>
          server.server === asked.server
            ? {
                ...server,
                connected: true,
                credential: server.scope === "space" ? "space-and-user" : "user",
                reason: undefined,
              }
            : server,
        );
        return {
          server: asked.server,
          connected: true,
          user: account.id,
        } satisfies CommandResultMap["mcp_connect"];
      }
      case "mcp_oauth_info": {
        const asked = args as { server: string };
        const known = space.servers.find((server) => server.server === asked.server);
        if (!known) throw refuseCommand("not_found", "no such MCP server");
        if (known.url === null) {
          throw refuseCommand("invalid_argument", "only an HTTP MCP server uses an OAuth client");
        }
        const override = space.oauthInfo[known.server];
        const oauth_client = override?.oauth_client ?? known.oauth_client;
        const registration_supported = override?.registration_supported ?? false;
        const sign_in_ready =
          override?.sign_in_ready ?? (registration_supported || oauth_client !== undefined);
        const reason =
          override?.reason ?? (sign_in_ready ? undefined : ("client_required" as const));
        return {
          server: known.server,
          url: known.url,
          issuer: override?.issuer ?? "https://auth.example.com",
          redirect_uri: override?.redirect_uri ?? oauthRedirectUri(),
          registration_supported,
          scopes_supported: override?.scopes_supported ?? ["read", "write"],
          ...(oauth_client === undefined ? {} : { oauth_client }),
          sign_in_ready,
          ...(reason === undefined ? {} : { reason }),
        } satisfies CommandResultMap["mcp_oauth_info"];
      }
      case "mcp_oauth_client_set": {
        const asked = args as {
          server: string;
          client_id: string;
          client_secret?: string | null;
          scopes?: string | null;
          auth_method?: "none" | "client_secret_basic" | "client_secret_post";
          send_resource?: boolean;
        };
        space.sent.push(asked);
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only an Admin configures an OAuth client");
        }
        const known = space.servers.find((server) => server.server === asked.server);
        if (!known) throw refuseCommand("not_found", "no such MCP server");
        if (known.url === null) {
          throw refuseCommand("invalid_argument", "only an HTTP MCP server uses an OAuth client");
        }
        const has_secret =
          asked.client_secret !== null &&
          asked.client_secret !== undefined &&
          asked.client_secret !== "";
        const auth_method = asked.auth_method ?? (has_secret ? "client_secret_basic" : "none");
        const send_resource = asked.send_resource ?? true;
        const client: NonNullable<McpServer["oauth_client"]> = {
          client_id: asked.client_id,
          has_secret,
          auth_method,
          send_resource,
          source: "space",
          ...(asked.scopes === null || asked.scopes === undefined || asked.scopes === ""
            ? {}
            : { scopes: asked.scopes }),
        };
        space.servers = space.servers.map((server) =>
          server.server === known.server ? { ...server, oauth_client: client } : server,
        );
        return {
          server: known.server,
          client_id: client.client_id,
          has_secret,
          auth_method: client.auth_method,
          send_resource: client.send_resource,
          ...(client.scopes === undefined ? {} : { scopes: client.scopes }),
          source: "space",
          cleared: false,
          user: account.id,
        } satisfies CommandResultMap["mcp_oauth_client_set"];
      }
      case "mcp_oauth_client_clear": {
        const asked = args as { server: string };
        space.sent.push(asked);
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only an Admin clears an OAuth client");
        }
        const known = space.servers.find((server) => server.server === asked.server);
        if (!known) throw refuseCommand("not_found", "no such MCP server");
        space.servers = space.servers.map((server) =>
          server.server === known.server ? { ...server, oauth_client: undefined } : server,
        );
        return {
          server: known.server,
          has_secret: false,
          cleared: true,
          user: account.id,
        } satisfies CommandResultMap["mcp_oauth_client_clear"];
      }
      case "mcp_remove": {
        const asked = args as { server: string };
        space.sent.push(asked);
        const removed = space.servers.find((server) => server.server === asked.server);
        space.servers = space.servers.filter((server) => server.server !== asked.server);
        return {
          server: asked.server,
          name: removed?.name ?? "server",
          user: account.id,
        } satisfies CommandResultMap["mcp_remove"];
      }
      case "mcp_sign_in_start": {
        const asked = args as {
          server?: string;
          name?: string;
          url?: string;
          scope?: "space" | "user";
        };
        space.sent.push(asked);
        // One browser sign-in is active per account: a newer start fails an
        // older one that still waits, and that older flow's poll then reads
        // the fixed reason. The newer flow stays pending.
        for (const earlier of space.signIns) {
          if (signInStateOf(earlier.id) === "pending") {
            space.signInStates[earlier.id] = "failed";
          }
        }
        space.signInSeq += 1;
        const started: SignInFlow = {
          id: `i${space.signInSeq}`,
          server: asked.server ?? null,
          name: asked.name ?? null,
          url: asked.url ?? null,
          scope: asked.scope ?? "space",
          done: false,
        };
        space.signInState = "pending";
        space.signIns = [...space.signIns, started];
        space.signInStates[started.id] = "pending";
        return {
          sign_in: started.id,
          url: bindUrl(started.id),
        } satisfies CommandResultMap["mcp_sign_in_start"];
      }
      case "mcp_sign_in_status": {
        const asked = args as { sign_in: string };
        space.sent.push(asked);
        const signingIn = space.signIns.find((flow) => flow.id === asked.sign_in);
        if (!signingIn) throw new Error(`the fake Space has no sign-in ${asked.sign_in}`);
        const state = signInStateOf(signingIn.id);
        space.signInStates[signingIn.id] = state;
        if (state === "finished" && !signingIn.done) {
          signingIn.done = true;
          if (signingIn.server !== null) {
            space.servers = space.servers.map((server) =>
              server.server === signingIn.server
                ? {
                    ...server,
                    connected: true,
                    credential: server.scope === "space" ? "space-and-user" : "user",
                    reason: undefined,
                  }
                : server,
            );
          } else {
            space.servers = [
              ...space.servers,
              {
                server: nextServerId(),
                name: signingIn.name ?? "server",
                transport: "streamable-http",
                url: signingIn.url ?? "https://mcp.example.com",
                scope: signingIn.scope,
                user: signingIn.scope === "user" ? account.id : null,
                by: account.id,
                by_name: account.display_name,
                connected: true,
                credential: signingIn.scope === "user" ? "user" : "space",
              },
            ];
          }
        }
        // An older flow answers with the reason the Space recorded when a
        // newer start replaced it; the newest one carries the fixed sentence a
        // refusal or an unreachable exchange reads.
        const replaced = space.signIns.at(-1)?.id !== signingIn.id;
        return {
          sign_in: asked.sign_in,
          state,
          server: signingIn.server,
          connected: state === "finished",
          reason:
            state === "failed" ? (replaced ? signInReplacedReason : signInRefusedReason) : null,
        } satisfies CommandResultMap["mcp_sign_in_status"];
      }
      case "bot_mcp_enable":
      case "bot_mcp_disable": {
        const asked = args as { bot: string; server: string };
        space.sent.push(asked);
        const known = [space.bot, space.otherBot, space.thirdBot].find(
          (candidate) => candidate.id === asked.bot,
        );
        if (known) {
          known.mcps =
            name === "bot_mcp_enable"
              ? [...new Set([...(known.mcps ?? []), asked.server])]
              : (known.mcps ?? []).filter((id) => id !== asked.server);
        }
        const serverName = space.servers.find((server) => server.server === asked.server)?.name;
        return {
          bot: asked.bot,
          server: asked.server,
          name: serverName ?? "server",
        } satisfies CommandResultMap["bot_mcp_disable"];
      }
      case "skill_list": {
        const snapshot = space.skills.map((skill) => ({ ...skill }));
        if (listGate) await listGate;
        return snapshot satisfies CommandResultMap["skill_list"];
      }
      case "skill_detail": {
        const asked = args as { skill: string; script?: string | null };
        const known = space.skills.find((skill) => skill.id === asked.skill);
        if (!known) throw refuseCommand("not_found", "no such Skill");
        const held = space.skillDetails[known.id];
        const detail: SkillDetail = held
          ? {
              ...held,
              scripts: held.scripts.map((script) => ({ ...script })),
              references: held.references.map((file) => ({ ...file })),
              assets: held.assets.map((file) => ({ ...file })),
            }
          : {
              skill: known.id,
              library: known.library,
              bot: known.bot,
              name: known.name,
              description: known.description,
              body: known.body,
              scripts: known.scripts.map((script) => ({
                ...script,
                content: `print(${JSON.stringify(known.name)})`,
              })),
              references: (known.references ?? []).map((file) => ({ ...file })),
              assets: (known.assets ?? []).map((file) => ({ ...file })),
              by: known.library === "space" ? account.id : botFor(known.bot ?? "").owner,
              plugin: known.plugin ?? null,
              truncated: false,
            };
        if (asked.script !== undefined && asked.script !== null) {
          const script = detail.scripts.find((candidate) => candidate.name === asked.script);
          if (!script) throw refuseCommand("not_found", "no such script");
          return {
            ...detail,
            scripts: [
              {
                ...script,
                content: script.content ?? `print(${JSON.stringify(known.name)})`,
              },
            ],
            truncated: false,
          } satisfies CommandResultMap["skill_detail"];
        }
        if (!held && detail.scripts.length > 10) {
          detail.truncated = true;
          detail.scripts = detail.scripts.map((script, index) =>
            index < 10 ? script : { name: script.name, sha256: script.sha256 },
          );
        }
        return detail satisfies CommandResultMap["skill_detail"];
      }
      case "skill_update": {
        const asked = args as SkillUpdateInput;
        space.sent.push(asked);
        const known = space.skills.find((skill) => skill.id === asked.skill);
        if (!known) throw refuseCommand("not_found", "no such Skill");
        if (known.plugin !== null && known.plugin !== undefined) {
          throw refuseCommand("forbidden", "a package Skill cannot be edited");
        }
        if (known.library === "space" && !account.is_admin) {
          throw refuseCommand("forbidden", "only an Admin changes a Space Skill");
        }
        if (known.library === "bot" && botFor(known.bot ?? "").owner !== account.id) {
          throw refuseCommand("forbidden", "only the Bot owner changes its Skill");
        }
        const updated: Skill = {
          ...known,
          description: asked.description,
          body: asked.body,
          scripts:
            asked.scripts == null
              ? known.scripts
              : asked.scripts.map((script, index) => ({
                  name: script.name,
                  sha256: `sha256:updated-${index + 1}`,
                })),
        };
        space.skills = space.skills.map((skill) => (skill.id === updated.id ? updated : skill));
        const held = space.skillDetails[updated.id];
        if (held) {
          space.skillDetails[updated.id] = {
            ...held,
            description: updated.description,
            body: updated.body,
            scripts: updated.scripts.map((script, index) => {
              const content = asked.scripts?.[index]?.content ?? held.scripts[index]?.content;
              return content === undefined
                ? { name: script.name, sha256: script.sha256 }
                : { name: script.name, sha256: script.sha256, content };
            }),
            truncated: updated.scripts.some(
              (_, index) =>
                (asked.scripts?.[index]?.content ?? held.scripts[index]?.content) === undefined,
            ),
          };
        }
        emit("neha.skill.updated", { skill: updated.id, by: account.id });
        return {
          skill: updated.id,
          name: updated.name,
          description: updated.description,
          scripts: updated.scripts.map((script) => script.name),
          user: account.id,
        } satisfies CommandResultMap["skill_update"];
      }
      case "skill_add": {
        const asked = args as {
          library: "space" | "bot";
          bot?: string;
          document: string;
          scripts?: { name: string; content: string }[];
        };
        space.sent.push(asked);
        const added: Skill = {
          id: `k${space.skills.length + 1}`,
          name: "Added skill",
          description: "Added by a test.",
          body: asked.document,
          scripts: (asked.scripts ?? []).map((script) => ({
            name: script.name,
            sha256: "sha256:0",
          })),
          library: asked.library,
          bot: asked.bot ?? null,
        };
        space.skills = [...space.skills, added];
        return {
          skill: added.id,
          library: added.library,
          bot: added.bot,
          name: added.name,
          description: added.description,
          scripts: added.scripts.map((script) => script.name),
        } satisfies CommandResultMap["skill_add"];
      }
      case "skill_remove": {
        const asked = args as { skill: string };
        space.sent.push(asked);
        const removed = space.skills.find((skill) => skill.id === asked.skill);
        space.skills = space.skills.filter((skill) => skill.id !== asked.skill);
        return {
          skill: asked.skill,
          name: removed?.name ?? "skill",
        } satisfies CommandResultMap["skill_remove"];
      }
      case "bot_skill_enable":
      case "bot_skill_disable": {
        const asked = args as { bot: string; skill: string };
        space.sent.push(asked);
        const known = [space.bot, space.otherBot, space.thirdBot].find(
          (candidate) => candidate.id === asked.bot,
        );
        if (known) {
          known.skills =
            name === "bot_skill_enable"
              ? [...new Set([...(known.skills ?? []), asked.skill])]
              : (known.skills ?? []).filter((id) => id !== asked.skill);
        }
        const skillName = space.skills.find((skill) => skill.id === asked.skill)?.name;
        return {
          bot: asked.bot,
          skill: asked.skill,
          name: skillName ?? "skill",
          enabled: name === "bot_skill_enable",
        } satisfies CommandResultMap["bot_skill_disable"];
      }
      case "plugin_list": {
        const snapshot = space.packages.map((plugin) => ({ ...plugin }));
        if (listGate) await listGate;
        return snapshot satisfies CommandResultMap["plugin_list"];
      }
      case "plugin_detail": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        if (detailGate) await detailGate;
        const known = space.packages.find((plugin) => plugin.plugin === asked.plugin);
        if (!known) throw refuseCommand("not_found", "no such package");
        return packageView(known) satisfies CommandResultMap["plugin_detail"];
      }
      case "plugin_browse": {
        // Like the Space's answer, every row is its own copy, in the order the
        // indexes and their packages were configured.
        const asked = args as { refresh: boolean };
        space.sent.push(asked);
        const snapshot = {
          indexes: space.browse.indexes.map((known) => ({ ...known })),
          packages: space.browse.packages.map((known) => {
            const installed = space.packages.find((pkg) => pkg.name === known.name);
            return {
              ...known,
              installed: installed !== undefined,
              installed_version: installed?.version ?? null,
              update_available: installed
                ? known.update_available && installed.version !== known.version
                : false,
              keywords: [...known.keywords],
            };
          }),
          truncated: space.browse.truncated,
          public_directory_kind: space.browse.public_directory_kind ?? null,
          allow_custom_mcp_urls: space.browse.allow_custom_mcp_urls !== false,
        };
        if (browseGate) await browseGate;
        return snapshot satisfies CommandResultMap["plugin_browse"];
      }
      case "plugin_preview_index": {
        const asked = args as { index: string; name: string };
        space.sent.push(asked);
        if (previewGate) await previewGate;
        const entry = browseEntry(asked.index, asked.name);
        if (!entry) throw refuseCommand("not_found", "no such package in the index");
        return previewFor(entry, asked.index) satisfies CommandResultMap["plugin_preview_index"];
      }
      case "plugin_install_index": {
        const asked = args as {
          index: string;
          name: string;
          expected_digest: string;
          expected_source: string;
          expected_installed_digest?: string;
        };
        space.sent.push(asked);
        const entry = browseEntry(asked.index, asked.name);
        if (!entry) throw refuseCommand("not_found", "no such package in the index");
        // The Space refuses an entry whose bytes or source changed since the
        // preview; the page the client confirmed names both.
        const preview = previewFor(entry, asked.index);
        if (preview.digest !== asked.expected_digest) {
          throw refuseCommand(
            "invalid_argument",
            "the package changed since it was previewed; review it again before installing",
          );
        }
        if (preview.source !== asked.expected_source) {
          throw refuseCommand(
            "invalid_argument",
            "the package's source changed since it was previewed; review it again before installing",
          );
        }
        if (asked.expected_installed_digest !== undefined) {
          const current = space.packages.find((pkg) => pkg.name === asked.name);
          if (
            current?.digest !== asked.expected_installed_digest ||
            space.packageOrigins[current.plugin] !== asked.index
          ) {
            throw refuseCommand(
              "invalid_argument",
              "the installed package changed since this update was prepared",
            );
          }
        }
        const installed = installPreview(
          entry,
          preview,
          space.indexInstallSource ?? preview.source,
          asked.index,
        );
        // The entry is one the Space holds now, so the next browse answer marks
        // it as installed.
        space.browse = {
          ...space.browse,
          packages: space.browse.packages.map((known) =>
            known.index === entry.index && known.name === entry.name
              ? {
                  ...known,
                  installed: true,
                  installed_version: installed.version,
                  update_available: false,
                }
              : known,
          ),
        };
        // The Space recorded the install; the answer the client reads is lost.
        const lost = space.lostIndexInstalls.get(entry.name);
        if (lost !== undefined) {
          space.lostIndexInstalls.delete(entry.name);
          throw lost;
        }
        // The command returns an install summary, not the package detail. The
        // client must read plugin_detail with this new id.
        return {
          plugin: installed.plugin,
          name: installed.name,
          version: installed.version,
          digest: installed.digest,
          commit: installed.commit,
          source: installed.source,
          servers: installed.servers.map((server) => ({
            server: server.server,
            name: server.name,
            url: server.url ?? undefined,
            command: server.command ?? undefined,
            transport: server.transport ?? undefined,
          })),
          skills: installed.skills,
          skipped: [],
          user: account.id,
        } satisfies CommandResultMap["plugin_install_index"];
      }
      case "plugin_preview": {
        const asked = args as { source: string };
        space.sent.push(asked);
        if (previewGate) await previewGate;
        return (space.sourcePreviews[asked.source] ??
          indexPreview(indexEntry({ name: "custom", version: null }), {
            source: asked.source,
            digest: `sha256:${"4".repeat(64)}`,
          })) satisfies CommandResultMap["plugin_preview"];
      }
      case "plugin_install_pinned": {
        const asked = args as { source: string; digest: string };
        space.sent.push(asked);
        const preview =
          space.sourcePreviews[asked.source] ??
          indexPreview(indexEntry({ name: "custom", version: null }), {
            source: asked.source,
            digest: `sha256:${"4".repeat(64)}`,
          });
        if (preview.digest !== asked.digest) {
          throw refuseCommand(
            "invalid_argument",
            "the package changed since it was previewed; review it again before installing",
          );
        }
        const installed = installPreview(
          indexEntry({ name: preview.name, version: preview.version }),
          preview,
          asked.source,
          asked.source,
        );
        return {
          plugin: installed.plugin,
          name: installed.name,
          version: installed.version,
          digest: installed.digest,
          commit: installed.commit,
          source: installed.source,
          servers: installed.servers.map((server) => ({
            server: server.server,
            name: server.name,
            url: server.url ?? undefined,
            command: server.command ?? undefined,
            transport: server.transport ?? undefined,
          })),
          skills: installed.skills,
          skipped: [],
          user: account.id,
        } satisfies CommandResultMap["plugin_install_pinned"];
      }
      case "plugin_preview_url": {
        const asked = args as UrlPreviewRequest;
        space.sent.push(asked);
        if (previewGate) await previewGate;
        if (space.browse.allow_custom_mcp_urls === false) {
          if (!asked.from_public_directory) {
            throw refuseCommand(
              "forbidden",
              "this Deployment does not allow adding a custom MCP URL",
            );
          }
          // The Space re-runs the directory's search: a claim for a URL or
          // fixed headers the directory never returned is refused.
          const offered = space.directoryResults.some(
            (entry) =>
              entry.mcp_url === asked.url && sameHeaders(entry.headers ?? {}, asked.headers ?? {}),
          );
          if (!offered) {
            throw refuseCommand(
              "forbidden",
              "the URL is not one the public MCP directory returned; review it in Discover before adding it",
            );
          }
        }
        const preview = space.urlPreviews[asked.url];
        if (!preview) throw refuseCommand("not_found", "the URL preview was not prepared");
        // The preview echoes a directory-search hint it carried so the install
        // can repeat the same provenance check.
        const echoed =
          asked.directory_query === undefined ||
          asked.directory_query === null ||
          preview.plugin.directory_query !== undefined
            ? preview
            : {
                ...preview,
                plugin: { ...preview.plugin, directory_query: asked.directory_query },
              };
        return echoed satisfies CommandResultMap["plugin_preview_url"];
      }
      case "plugin_install_url": {
        const asked = args as UrlInstallRequest;
        space.sent.push(asked);
        if (space.browse.allow_custom_mcp_urls === false) {
          if (!asked.plugin.from_public_directory) {
            throw refuseCommand(
              "forbidden",
              "this Deployment does not allow adding a custom MCP URL",
            );
          }
          const offered = space.directoryResults.some(
            (entry) =>
              entry.mcp_url === asked.plugin.url &&
              sameHeaders(entry.headers ?? {}, asked.plugin.headers ?? {}),
          );
          if (!offered) {
            throw refuseCommand(
              "forbidden",
              "the URL is not one the public MCP directory returned; review it in Discover before adding it",
            );
          }
        }
        const preview = space.urlPreviews[asked.plugin.url];
        if (!preview) throw refuseCommand("not_found", "the URL preview was not prepared");
        // The Space refuses bytes that changed since the preview; the page the
        // caller confirmed names the digest it showed.
        if (preview.package.digest !== asked.expected_digest) {
          throw refuseCommand(
            "invalid_argument",
            "the package changed since it was previewed; review it again before installing",
          );
        }
        const installed = installPreview(
          indexEntry({
            index: -1,
            name: preview.package.name,
            version: preview.package.version ?? null,
            description: preview.package.description,
          }),
          preview.package,
          asked.plugin.url,
          `url:${asked.plugin.url}`,
        );
        return {
          plugin: installed.plugin,
          name: installed.name,
          version: installed.version,
          digest: installed.digest,
          commit: installed.commit,
          source: installed.source,
          servers: installed.servers.map((server) => ({
            server: server.server,
            name: server.name,
            url: server.url ?? undefined,
            command: server.command ?? undefined,
            transport: server.transport ?? undefined,
          })),
          skills: installed.skills,
          skipped: [],
          user: account.id,
        } satisfies CommandResultMap["plugin_install_url"];
      }
      case "public_directory_search": {
        const asked = args as { query: string };
        space.sent.push(asked);
        const query = asked.query.trim();
        space.directoryQueries.push(query);
        if (
          space.browse.public_directory_kind === undefined ||
          space.browse.public_directory_kind === null
        ) {
          throw refuseCommand(
            "forbidden",
            "this Deployment does not enable a public MCP directory",
          );
        }
        return {
          query,
          entries: space.directoryResults.map((entry) => ({
            ...entry,
            ...(entry.headers === undefined ? {} : { headers: { ...entry.headers } }),
          })),
          truncated: false,
        } satisfies CommandResultMap["public_directory_search"];
      }
      case "plugin_install": {
        const asked = args as { source: string };
        space.sent.push(asked);
        const added: InstalledPackage = {
          plugin: `g${space.packages.length + 1}`,
          name: "installed",
          version: null,
          commit: null,
          digest: "sha256:0",
          source: asked.source,
          enabled: true,
          servers: [],
          skills: [],
        };
        space.packages = [...space.packages, added];
        return {
          plugin: added.plugin,
          name: added.name,
          version: added.version,
          digest: added.digest,
          commit: added.commit,
          source: added.source,
          servers: [],
          skills: [],
          skipped: [],
          user: account.id,
        } satisfies CommandResultMap["plugin_install"];
      }
      case "plugin_enable":
      case "plugin_disable": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        const enabled = name === "plugin_enable";
        space.packages = space.packages.map((plugin) =>
          plugin.plugin === asked.plugin ? { ...plugin, enabled } : plugin,
        );
        return {
          plugin: asked.plugin,
          enabled,
          user: account.id,
        } satisfies CommandResultMap["plugin_disable"];
      }
      case "plugin_remove": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        const removed = space.packages.find((plugin) => plugin.plugin === asked.plugin);
        space.packages = space.packages.filter((plugin) => plugin.plugin !== asked.plugin);
        space.servers = space.servers.filter((server) => server.plugin !== asked.plugin);
        space.skills = space.skills.filter((skill) => skill.plugin !== asked.plugin);
        for (const known of [space.bot, space.otherBot, space.thirdBot, space.sharedBot]) {
          known.mcps = (known.mcps ?? []).filter(
            (server) => !removed?.servers.some((entry) => entry.server === server),
          );
          known.skills = (known.skills ?? []).filter(
            (skill) => !removed?.skills.some((entry) => entry.skill === skill),
          );
        }
        emit("neha.plugin.removed", { plugin: asked.plugin });
        return {
          plugin: asked.plugin,
          name: removed?.name ?? "package",
          user: account.id,
          ...(space.removeCleanup === null ? {} : { cleanup: space.removeCleanup }),
        } satisfies CommandResultMap["plugin_remove"];
      }
      case "user_list":
        // Like the Space's answer, each row is its own copy, in join order.
        return space.users.map((known) => ({ ...known })) satisfies CommandResultMap["user_list"];
      case "space_settings":
        return {
          your_spaces_url: space.yourSpacesUrl,
          space_name: space.spaceName,
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
          allow_personal_providers: space.allowPersonalProviders,
          default_thinking: space.defaultThinking,
          default_thinking_preference: space.defaultThinking,
          hosted: true,
        } satisfies CommandResultMap["space_settings"];
      case "space_update": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin changes the Space's settings",
          );
        }
        const asked = args as {
          welcome_bot: boolean;
          standing_work_paused?: boolean;
          allow_personal_providers?: boolean | null;
        };
        space.welcomeBot = asked.welcome_bot;
        space.standingWorkPaused = asked.standing_work_paused ?? false;
        if (typeof asked.allow_personal_providers === "boolean") {
          space.allowPersonalProviders = asked.allow_personal_providers;
        }
        emit("neha.space.updated", {
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
          allow_personal_providers: space.allowPersonalProviders,
        });
        return {
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
          allow_personal_providers: space.allowPersonalProviders,
          user: account.id,
        } satisfies CommandResultMap["space_update"];
      }
      case "quota_status": {
        const override = space.memberQuotaOverrides[space.account.id];
        const mode = override?.mode ?? "default";
        const limit =
          mode === "unlimited"
            ? undefined
            : mode === "custom"
              ? (override?.limit ?? undefined)
              : (space.defaultMonthlyLimitMicroUsd ?? undefined);
        return {
          member: {
            month_key: "2026-12",
            spent_micro_usd: 0,
            limit_micro_usd: limit,
            mode,
            resets_at: "2027-01-01T00:00:00Z",
            low_quota: false,
            exhausted: limit === 0,
          },
          deployment_credit: space.deploymentCredit ?? undefined,
          allow_personal_providers: space.allowPersonalProviders,
          hosted_compute_paused: false,
        } satisfies CommandResultMap["quota_status"];
      }
      case "usage_summary": {
        const asked = (args ?? {}) as { scope?: "me" | "space"; period?: UsagePeriod };
        const scope = asked.scope ?? "me";
        if (scope === "space" && !space.account.is_admin) {
          throw refuseCommand("forbidden", "only the Space Owner or an Admin views Space usage");
        }
        return {
          scope,
          period: asked.period ?? "month",
          total_cost_micro_usd: 0,
          model_cost_micro_usd: 0,
          compute_cost_micro_usd: 0,
          compute_seconds: 0,
          compute_sessions: 0,
          compute_rate_micro_usd_per_hour: 0,
          hosted_compute_paused: false,
          cache_savings_micro_usd: 0,
          usage: { uncached_input: 0, cache_read: 0, cache_write: 0, output: 0, reasoning: 0 },
          run_count: 0,
          call_count: 0,
          unpriced_calls: 0,
          space_provided_cost_micro_usd: 0,
          space_owned_cost_micro_usd: 0,
          deployment_cost_micro_usd: 0,
          personal_cost_micro_usd: 0,
          daily: [],
          by_model: [],
          by_bot: [],
          by_origin: [],
          by_member:
            scope === "space"
              ? space.users.map((u) => {
                  const ov = space.memberQuotaOverrides[u.id];
                  const mode = ov?.mode ?? "default";
                  const lim =
                    mode === "unlimited"
                      ? undefined
                      : mode === "custom"
                        ? (ov?.limit ?? undefined)
                        : (space.defaultMonthlyLimitMicroUsd ?? undefined);
                  return {
                    user_id: u.id,
                    display_name: u.display_name,
                    role: u.role,
                    month_spent_micro_usd: 0,
                    period_spent_micro_usd: 0,
                    space_cost_micro_usd: 0,
                    deployment_cost_micro_usd: 0,
                    usage: {
                      uncached_input: 0,
                      cache_read: 0,
                      cache_write: 0,
                      output: 0,
                      reasoning: 0,
                    },
                    calls: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    compute_sessions: 0,
                    unpriced_calls: 0,
                    mode,
                    effective_limit_micro_usd: lim,
                    exhausted: lim === 0,
                  };
                })
              : [],
          unpriced_space_models: [],
          my_quota:
            scope === "me"
              ? {
                  month_key: "2026-12",
                  spent_micro_usd: 0,
                  limit_micro_usd: space.defaultMonthlyLimitMicroUsd ?? undefined,
                  mode: "default",
                  resets_at: "2027-01-01T00:00:00Z",
                  low_quota: false,
                  exhausted: space.defaultMonthlyLimitMicroUsd === 0,
                }
              : undefined,
          deployment_credit: space.deploymentCredit ?? undefined,
        } satisfies CommandResultMap["usage_summary"];
      }
      case "space_quota_get": {
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only the Space Owner or an Admin views Space quotas");
        }
        return {
          month_key: "2026-12",
          resets_at: "2027-01-01T00:00:00Z",
          default_monthly_limit_micro_usd: space.defaultMonthlyLimitMicroUsd ?? undefined,
          members: space.users.map((u) => {
            const ov = space.memberQuotaOverrides[u.id];
            const mode = ov?.mode ?? "default";
            const lim =
              mode === "unlimited"
                ? undefined
                : mode === "custom"
                  ? (ov?.limit ?? undefined)
                  : (space.defaultMonthlyLimitMicroUsd ?? undefined);
            return {
              user_id: u.id,
              display_name: u.display_name,
              role: u.role,
              month_spent_micro_usd: 0,
              period_spent_micro_usd: 0,
              space_cost_micro_usd: 0,
              deployment_cost_micro_usd: 0,
              usage: { uncached_input: 0, cache_read: 0, cache_write: 0, output: 0, reasoning: 0 },
              calls: 0,
              compute_cost_micro_usd: 0,
              compute_seconds: 0,
              compute_sessions: 0,
              unpriced_calls: 0,
              mode,
              effective_limit_micro_usd: lim,
              exhausted: lim === 0,
            };
          }),
          unpriced_space_models: [],
          deployment_credit: space.deploymentCredit ?? undefined,
        } satisfies CommandResultMap["space_quota_get"];
      }
      case "space_quota_default_set": {
        if (space.account.role !== "owner") {
          throw refuseCommand("forbidden", "only the Space Owner sets the default limit");
        }
        const asked = (args ?? {}) as { monthly_limit_micro_usd?: number | null };
        space.defaultMonthlyLimitMicroUsd = asked.monthly_limit_micro_usd ?? null;
        return this.command("space_quota_get");
      }
      case "space_quota_member_set": {
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only the Space Owner or an Admin sets Member limits");
        }
        const asked = args as {
          user: string;
          mode: "default" | "unlimited" | "custom";
          monthly_limit_micro_usd?: number | null;
        };
        if (asked.mode === "default") {
          delete space.memberQuotaOverrides[asked.user];
        } else {
          space.memberQuotaOverrides[asked.user] = {
            mode: asked.mode,
            limit: asked.monthly_limit_micro_usd ?? null,
          };
        }
        return this.command("space_quota_get");
      }
      case "space_quotas_update": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin changes the Space's settings",
          );
        }
        const asked = args as {
          desktops_per_user: number;
          desktops_per_space: number;
        };
        if (asked.desktops_per_user < 1 || asked.desktops_per_space < 1) {
          throw refuseCommand("invalid_argument", "Desktop quotas must be at least 1");
        }
        if (asked.desktops_per_user > asked.desktops_per_space) {
          throw refuseCommand(
            "invalid_argument",
            "the per-User Desktop quota cannot exceed the per-Space quota",
          );
        }
        space.spaceQuotasUpdates.push(asked);
        space.computersCapability.limit = asked.desktops_per_user;
        space.computersCapability.space_limit = asked.desktops_per_space;
        return { ...asked, user: account.id } satisfies CommandResultMap["space_quotas_update"];
      }
      case "user_set_role": {
        if (space.account.role !== "owner") {
          throw refuseCommand("forbidden", "only the Space Owner changes a role");
        }
        const asked = args as { user: string; role: "admin" | "member" };
        space.roleChanges.push(asked);
        // Like the Space's answer, the list moves with the role it changed.
        space.users = space.users.map((known) =>
          known.id === asked.user ? { ...known, role: asked.role } : { ...known },
        );
        return {
          user: space.account.id,
          users: space.users.map((known) => ({ ...known })),
        } satisfies CommandResultMap["user_set_role"];
      }
      case "user_transfer": {
        if (space.account.role !== "owner") {
          throw refuseCommand("forbidden", "only the Space Owner transfers the Space");
        }
        const asked = args as { user: string };
        space.transfers.push(asked.user);
        // The Space's new Owner takes the Space, and the outgoing Owner becomes
        // an Admin.
        const outgoing = space.account.id;
        space.account.role = "admin";
        space.account.is_admin = true;
        space.users = space.users.map((known) => ({
          ...known,
          role: known.id === asked.user ? "owner" : known.id === outgoing ? "admin" : known.role,
        }));
        return {
          user: outgoing,
          users: space.users.map((known) => ({ ...known })),
        } satisfies CommandResultMap["user_transfer"];
      }
      case "user_primary_bot_set": {
        const asked = args as { bot: string | null };
        if (asked.bot !== null) {
          const known = botFor(asked.bot);
          if (known.id !== asked.bot || known.owner !== account.id) {
            throw refuseCommand("not_found", "no such Bot");
          }
        }
        space.primaryBot = asked.bot;
        emit("neha.user.primary_bot_set", { user: account.id, bot: asked.bot });
        return {
          user: account.id,
          primary_bot: asked.bot,
        } satisfies CommandResultMap["user_primary_bot_set"];
      }
      case "subagent_list": {
        return { subagents: space.subagentRows } satisfies CommandResultMap["subagent_list"];
      }
      default: {
        // These commands exist in the wire contract but no browser scenario
        // needs yet. A newly generated command reaches this branch too, and
        // the assignment below fails to compile until the test either handles
        // it or names it explicitly here.
        type UnsupportedCommandName =
          | "group_threads_list"
          | "group_canvas_save"
          | "space_info"
          | "chat_suggestions"
          | "computer_grant_add"
          | "computer_grant_remove"
          | "computer_permission_request"
          | "conversation_list"
          | "mcp_sign_in_finish"
          | "model_reset"
          | "model_set"
          | "model_set_enabled"
          | "provider_preview"
          | "control_release"
          | "process_session_list"
          | "process_session_inspect"
          | "process_session_stop"
          | "subagent_show"
          | "subagent_stop";
        const unsupported: UnsupportedCommandName = name;
        throw new Error(`the fake Space cannot answer ${unsupported}`);
      }
    }
  }
}

// The ephemeral notice the real Space sends outside the record stream.
export function emitComputerChanged(computer: string): void {
  FakeCommands.current?.onComputerChanged?.(computer);
}
