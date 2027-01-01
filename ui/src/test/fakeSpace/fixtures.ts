// The fake Space's fixed fixtures and pure builders. Tests that need a
// particular shape call one of these instead of hand-building a record, and
// the state, helpers, and command modules share the same starting data.
import { spaceEndpoints } from "@/generated/endpoints";
import type {
  Account,
  AutomationFireView,
  AutomationView,
  BoardView,
  Bot,
  Card,
  Chat,
  Computer,
  DeploymentConfig,
  DirectoryEntryView,
  FileSummary,
  HostAccount,
  IndexEntryView,
  InstalledPlugin,
  McpServer,
  MemoryKind,
  Message,
  Model,
  PageView,
  PluginBrowseView,
  PluginIndexView,
  PluginView,
  RunListItem,
  RunTraceResult,
  Session,
  Skill,
  SpaceInvitation,
  ThinkingLevel,
  UrlPluginInput,
  UrlPreviewView,
  Usage,
  User,
} from "@/shared/api";

export type DesktopCapability = {
  hosted_computers: boolean;
  limit: number;
  used: number;
  space_limit: number;
  space_used: number;
  always_on: boolean;
  compute_supported?: boolean;
  compute_rate_micro_usd_per_hour?: number;
  compute_paused?: boolean;
};

export type AdminComputer = {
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

export function accountOf(overrides: Partial<Account> = {}): Account {
  return {
    id: "u1",
    display_name: "Ada",
    is_admin: true,
    role: "owner",
    ...overrides,
  };
}

export function hostAccountOf(overrides: Partial<HostAccount> = {}): HostAccount {
  return {
    id: "a1",
    email: null,
    username: "ada",
    email_verified: false,
    display_name: "Ada",
    is_operator: true,
    space_quota: 1,
    status: "active",
    created_at: 0,
    ...overrides,
  };
}

export function deploymentConfigOf(overrides: Partial<DeploymentConfig> = {}): DeploymentConfig {
  return {
    initialized: true,
    ux_mode: "single",
    address_mode: "single_origin",
    require_email: false,
    email_delivery: false,
    email_otp_enabled: false,
    registration_mode: "invite_only",
    default_space_quota: 0,
    passkey_enabled: false,
    default_space_id: "s1",
    root_origin: "https://neha.test",
    domain: "neha.test",
    password_login: true,
    external_providers: [],
    account: null,
    ...overrides,
  };
}

export function boardOf(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

export function modelOf(overrides: Partial<Model> = {}): Model {
  return {
    id: "m1",
    provider: "v1",
    name: "Atlas",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    ...overrides,
  };
}

export function messageOf(overrides: Partial<Message> = {}): Message {
  return {
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: "u1",
    text: "",
    file: null,
    at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    run: null,
    ...overrides,
  };
}

export function chatOf(overrides: Partial<Chat> = {}): Chat {
  return {
    id: "h1",
    owner: "u1",
    bot: "b1",
    status: "idle",
    active_run: null,
    plan: null,
    ...overrides,
  };
}

export const account: Account = accountOf();

// The Users the Space lists, in the order they joined: the Owner, an Admin, and
// a Member. A test may replace the list to decide what the People section shows.
const adminUser: User = { id: "u2", display_name: "Grace", role: "admin", authenticator: false };
const memberUser: User = { id: "u3", display_name: "Linus", role: "member", authenticator: false };
export function defaultUsers(): User[] {
  return [
    {
      id: account.id,
      display_name: account.display_name,
      role: account.role,
      authenticator: false,
    },
    { ...adminUser },
    { ...memberUser },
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
export function defaultSessions(): Session[] {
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
export const MEMORY_LIMITS: Record<MemoryKind, number> = { rule: 4_000, note: 16_000 };

export function usageOf(overrides: Partial<Usage> = {}): Usage {
  return {
    uncached_input: 0,
    cache_read: 0,
    cache_write: 0,
    output: 0,
    reasoning: 0,
    web_search_requests: 0,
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
    step_count: 0,
    steps: [],
    has_earlier: false,
    has_later: false,
    ...overrides,
  };
}

export function botOf(overrides: Partial<Bot> = {}): Bot {
  return {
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
    mcps: [] as string[],
    skills: [] as string[],
    ...overrides,
  };
}

export function defaultBot(): Bot {
  return botOf({ mcps: ["s1"], skills: ["k1"] });
}

export function defaultOtherBot(): Bot {
  return botOf({
    id: "b2",
    name: "Quill",
    chat: "h2",
    created: "2026-01-01T00:00:01.000Z",
  });
}

export function defaultThirdBot(): Bot {
  return botOf({
    id: "b3",
    name: "Sage",
    chat: "h3",
    created: "2026-01-01T00:00:02.000Z",
  });
}

export function defaultSharedBot(): Bot {
  return botOf({
    id: "b4",
    owner: "u2",
    name: "Aria",
    chat: "h4",
    created: "2026-01-01T00:00:03.000Z",
    access: { kind: "named", users: ["u1"] },
  });
}

// The MCP servers and skills the default Bot uses, when the Space lists them.
export const bot: Bot = defaultBot();
export const otherBot: Bot = defaultOtherBot();
export const thirdBot: Bot = defaultThirdBot();
// A Bot another User owns, shared with the caller by name. A test lists it in
// `space.extraBots` to read the roster and the panel as a User who may use a
// Bot it does not own. Opening it makes the caller's own Chat with it.
export const sharedBot: Bot = defaultSharedBot();

export function defaultComputer(): Computer & { sandboxed: boolean | null } {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/w",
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
}

export function defaultOtherComputer(): Computer & { sandboxed: boolean | null } {
  return {
    id: "p9",
    owner: "u1",
    kind: "local",
    online: false,
    working_dir: "/other",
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
}

export function defaultHostedComputer(): Computer & { sandboxed: boolean | null } {
  return {
    id: "p5",
    owner: "u1",
    kind: "hosted",
    online: true,
    working_dir: "/hosted",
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
    sandboxed: true as boolean | null,
  };
}

export const computer: Computer & { sandboxed: boolean | null } = defaultComputer();
// Another paired Local Computer, which is where a Bot may move.
export const otherComputer: Computer & { sandboxed: boolean | null } = defaultOtherComputer();
// The Computer the Space runs itself, which every User gets when they first
// create a Bot. A Hosted Computer's sharing may change.
export const hostedComputer: Computer & { sandboxed: boolean | null } = defaultHostedComputer();

export function defaultChat(): Chat {
  return { id: "h1", owner: "u1", bot: "b1" } as unknown as Chat;
}

export function defaultOtherChat(): Chat {
  return { id: "h2", owner: "u1", bot: "b2" } as unknown as Chat;
}

export function defaultThirdChat(): Chat {
  return { id: "h3", owner: "u1", bot: "b3" } as unknown as Chat;
}

// A fresh Chat carries only what its creation events name: a test that wants
// the Space to project a state sets `space.statuses` and `space.activeRuns`,
// and one that wants the page to read the record leaves them away.
export const chat = defaultChat();
export const otherChat = defaultOtherChat();
export const thirdChat = defaultThirdChat();
export const computers: Computer[] = [computer, otherComputer, hostedComputer];

// The MCP servers the fake Space lists: one the Admin connected for the Space,
// and one a package brought which nobody connected yet.
export const searchServer: McpServer = {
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
export const reportServer: McpServer = {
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
export const installedPackage: InstalledPlugin = {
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

export function defaultServers(): McpServer[] {
  return [
    { ...searchServer },
    { ...reportServer },
    {
      ...stdioServer,
      args: stdioServer.args ? [...stdioServer.args] : undefined,
      env: stdioServer.env ? { ...stdioServer.env } : undefined,
    },
  ];
}

export function defaultPackages(): InstalledPlugin[] {
  return [
    {
      ...installedPackage,
      servers: installedPackage.servers.map((server) => ({ ...server })),
      skills: installedPackage.skills.map((skill) => ({ ...skill })),
    },
  ];
}

export const readyIndex = "https://index.example.com";
export const unavailableIndex = "https://mirror.example.com";

// One configured index, as `plugin_browse` states it. A test names the package
// index it means, and the error an unavailable one reported.
export function indexState(overrides: Partial<PluginIndexView> = {}): PluginIndexView {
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
  indexes: PluginIndexView[],
  packages: IndexEntryView[],
  truncated = false,
): PluginBrowseView {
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
    package?: Partial<PluginView>;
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
  overrides: Partial<PluginView> = {},
): PluginView {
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
export function defaultBrowse(): PluginBrowseView {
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

export const spaceSkill: Skill = {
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

export function defaultSkills(): Skill[] {
  return [
    {
      ...spaceSkill,
      scripts: spaceSkill.scripts.map((entry) => ({ ...entry })),
      references: spaceSkill.references?.map((entry) => ({ ...entry })),
      assets: spaceSkill.assets?.map((entry) => ({ ...entry })),
    },
  ];
}

// The URL a browser sign-in is opened at: the Space's own origin, never the
// provider's. The bind route sets the Space's cookie and redirects to the
// provider, so the page opens exactly this URL and adds nothing to it. The
// one-time ticket lets an external browser without the Space session bind.
export function bindUrl(signIn: string): string {
  return `${window.location.origin}${spaceEndpoints.mcpSigninBind}?sign_in=${signIn}&ticket=ticket-${signIn}`;
}

// The browser callback an Admin registers with an authorization server. The
// Space derives it from the origin the browser reached it at.
export function oauthRedirectUri(): string {
  return `${window.location.origin}${spaceEndpoints.mcpSignin}`;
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

// One Automation as the Bot details tab reads it. Tests change only the
// fields their case is about; the rest stay fixed and deterministic.
export function automationsOf(overrides: Partial<AutomationView> = {}): AutomationView {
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
    webhook_secret_configured: false,
    webhook_queued_count: 0,
    seq: "1",
    can_manage: true,
    ...overrides,
  };
}

// One Firing in an Automation's recent history.
export function automationFiringsOf(
  overrides: Partial<AutomationFireView> = {},
): AutomationFireView {
  return {
    scheduled_at: "2026-01-08T09:00:00.000Z",
    fired_at: "2026-01-08T09:00:01.000Z",
    outcome: { kind: "started", run: "sr1" },
    run_status: "succeeded",
    run_error: null,
    ...overrides,
  };
}

// One browser sign-in the fake Space started.
export interface SignInFlow {
  id: string;
  server: string | null;
  name: string | null;
  url: string | null;
  scope: "space" | "user";
  done: boolean;
}
