// A Space that answers every command from memory and records what it was asked.
// Tests import `space` to set up and read what happened, and hand
// `FakeCommands` to the client in place of its WebSocket.
import { vi } from "vitest";
import type {
  Account,
  Approval,
  BoardView,
  Bot,
  BotAccess,
  Card,
  CatalogStatus,
  CatalogVendor,
  Chat,
  ChatStatus,
  CommandCall,
  Computer,
  EventKind,
  FileSummary,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  IndexEntryView,
  InFlightMode,
  InstalledPackage,
  Invitation,
  McpServer,
  MemoryEntry,
  MemoryKind,
  MemoryList,
  Message,
  Model,
  NotificationList,
  NotificationScope,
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
  QuestionDecision,
  QuestionView,
  RecordEvent,
  Rule,
  RunView,
  RunWait,
  SearchResults,
  Session,
  Skill,
  StandingWorkFireView,
  StandingWorkUpdate,
  StandingWorkView,
  SubscriptionHandlers,
  TaskView,
  ThinkingLevel,
  ThreadSummary,
  Usage,
  User,
} from "@/shared/api";
import { createVaultDomain, emptyVaultState, resetVault } from "./fakeSpace/vault";

type DesktopCapability = {
  desktops: boolean;
  limit: number;
  used: number;
  space_limit: number;
  space_used: number;
  always_on: boolean;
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
function invitationFor(seq: number, label = ""): Invitation {
  return {
    id: `inv${seq}`,
    label,
    created_at: new Date(2026, 0, 1, 12).toISOString(),
    expires_at: new Date(2026, 0, 8, 12).toISOString(),
  };
}

// The password every account of the fake Space signs in with, and the one a
// password change must name as the current password.
export const PASSWORD = "correct horse battery";

// The one code every Authenticator in the fake Space shows. A test changes the
// directory or refuses a command to exercise any other outcome.
export const TOTP_CODE = "123456";
const TOTP_SECRET = "JBSWY3DPEHPK3PXP";
let authenticatorAttempts = 0;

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
      created_at: SESSION_SIGNED_IN,
      last_seen: SESSION_LAST_SEEN,
      current: true,
    },
    {
      id: "s1",
      kind: "cli",
      name: "laptop",
      created_at: SESSION_SIGNED_IN,
      last_seen: SESSION_LAST_SEEN,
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

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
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
  computer: "p1",
  chat: "h2",
  created: "2026-01-01T00:00:01.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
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
  computer: "p1",
  chat: "h3",
  created: "2026-01-01T00:00:02.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [] as string[],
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
  computer: "p1",
  chat: "h4",
  created: "2026-01-01T00:00:03.000Z",
  access: { kind: "named", users: ["u1"] },
  manage_bots: false,
  full_access: false,
  grants: [],
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  mcps: [],
  skills: [],
};
const computer = {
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
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  // The daemon fences this machine's commands, and it has said so. A test may
  // take the word away, or leave the Computer yet to give it.
  sandboxed: true as boolean | null,
};
// Another paired Local Computer, which is where a Bot may move.
const otherComputer = {
  id: "p9",
  owner: "u1",
  kind: "local",
  online: false,
  workspace: "/other",
  name: "Laptop",
  sharing: "shared" as Computer["sharing"],
  space: false,
  screen: false,
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  sandboxed: true as boolean | null,
};
// The Computer the Space runs itself, which every User gets when they first
// create a Bot. A Hosted Computer's sharing may change.
const hostedComputer = {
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
  asleep: false,
  starting: false,
  supports_grants: false,
  supports_full_access: false,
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
    skipped: [],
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
  return { indexes, packages, truncated };
}

// The page `plugin_preview_index` answers with for one browse entry: the
// package as the index would install it, before the Space holds it. A test
// replaces the fields that matter to it.
export function indexPreview(
  entry: IndexEntryView,
  overrides: Partial<PackageView> = {},
): PackageView {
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
        name: "Reports",
        transport: "streamable-http",
        url: "https://mcp.example.com/reports",
        command: null,
      },
    ],
    skills: [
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
        name: "reports",
        version: "1.2.0",
        description: "Writes the weekly report.",
        category: "Writing",
        keywords: ["report", "weekly"],
        installed: true,
      }),
      indexEntry({
        name: "search",
        version: "0.4.1",
        description: "Searches the web.",
        category: "Tools",
        keywords: ["search"],
      }),
      indexEntry({ name: "notes", category: "Writing" }),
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

// The package row the Space records when an index entry installs: the name and
// version the index declared, the content digest the preview stated, and the
// source it was read from.
function indexInstalledPackage(
  entry: IndexEntryView,
  digest: string,
  source: string,
): InstalledPackage {
  return {
    plugin: `g${space.packages.length + 1}`,
    name: entry.name,
    version: entry.version,
    commit: null,
    digest,
    source,
    enabled: true,
    servers: [],
    skills: [],
  };
}

const spaceSkill: Skill = {
  id: "k1",
  name: "Weekly report",
  description: "Writes the week's report from the record.",
  body: "Write the week's report.",
  scripts: [],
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

// One Bot as the caller sees it: a Bot the caller does not own keeps its name,
// access, Model, and Computer kind, but not the owner's machine configuration.
// `viewer_chat` is the caller's own Chat with it, or null.
function viewerBot(known: Bot): Bot {
  const own = space.chats.find(
    (entry) => entry.bot === known.id && entry.owner === space.account.id,
  );
  return {
    ...known,
    viewer_chat: known.owner === space.account.id ? known.chat : (own?.id ?? null),
    primary: known.owner === space.account.id && known.id === space.primaryBot,
    ...(known.owner === space.account.id ? {} : { grants: [], full_access: false }),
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
    space.primaryBot !== null ||
    space.chats.length > 0 ||
    space.groups.length > 0 ||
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
function project(known: Chat): Chat {
  const status = space.statuses[known.id];
  const active = space.activeRuns[known.id];
  const plan = active == null ? undefined : space.runs[active]?.plan;
  const waiting = active == null ? undefined : space.waiting[active];
  return {
    ...known,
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

// Keeps the Thread list answer in step with a Message the fake Space accepted.
// Tests that need a particular projection still set `space.groupThreads`
// directly; ordinary sends exercise the same root/reply bookkeeping as a Space.
function recordGroupThread(group: Group, message: Message): void {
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

function groupRole(group: Group): GroupRole | null {
  if (group.owner === account.id) return "manage";
  const member = group.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  return member?.role ?? group.everyone ?? null;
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
  if (!group || !readsGroup(group)) throw refuseCommand("not_found", "no such Task");
  return task;
}

function requireTaskManager(task: TaskView): void {
  requireTask(task);
  const group = space.groups.find((known) => known.id === task.group);
  if (task.owner !== account.id && (group ? groupRole(group) : null) !== "manage") {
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

function addTaskMessage(group: Group, text: string, replyTo?: string): Message {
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
  boards: [] as BoardView[],
  tasks: [] as TaskView[],
  groupMessages: [] as Message[],
  groupApprovals: [] as GroupApproval[],
  groupCreates: [] as { name: string; users?: string[]; bots?: string[]; public?: boolean }[],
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
  boardCreates: [] as { name: string; claimants: string[]; tags: string[] }[],
  boardUpdates: [] as {
    board: string;
    name?: string | null;
    claimants?: string[] | null;
    tags?: string[] | null;
  }[],
  boardDeletes: [] as string[],
  groupBoardSets: [] as { group: string; board?: string | null }[],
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
  packages: [installedPackage] as InstalledPackage[],
  skills: [spaceSkill] as Skill[],
  // The packages the Space's indexes offer, like plugin_browse answers. A test
  // replaces the view to choose the categories, indexes, and entries a page
  // reads.
  browse: defaultBrowse() as PackageBrowseView,
  // The page `plugin_preview_index` answers with for one entry, by
  // `${index} ${name}`. An entry a test does not name answers with its own
  // preview of the index's package.
  indexPreviews: {} as Record<string, PackageView>,
  // The package names whose index install the fake records but answers with a
  // reason the test chose: a timeout-shaped refusal whose install the Space
  // still finished.
  lostIndexInstalls: new Map<string, unknown>(),
  // The source the fake records for an index install, when a test wants it to
  // look like another index installed the same bytes; null records the source
  // the preview page stated.
  indexInstallSource: null as string | null,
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
    status: "taking_control" | "declined" | "stale_request";
    run_status?: string;
    waiting?: RunWait | null;
  },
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
  // The Providers the Space has connected, like provider_list answers.
  providers: [] as Provider[],
  // The Models the Space offers, like model_list answers.
  models: [] as Model[],
  // The Computers the Space knows, like computer_list answers. A Bot may move
  // between the paired Local ones.
  computers: computers,
  // The rules each Bot holds, like rule_list answers.
  rules: [] as Rule[],
  // Whether this fake Space speaks the Standing Work protocol. A test clears
  // it to model an older Space whose panel must hide the tab.
  standingWorkSupported: true,
  standingWork: [] as StandingWorkView[],
  standingHistory: {} as Record<string, StandingWorkFireView[]>,
  standingUpdates: [] as StandingWorkUpdate[],
  standingRemoves: [] as string[],
  standingRuns: [] as string[],
  standingHistoryReads: [] as { work: string; limit?: number | null }[],
  standingRunResult: null as null | {
    work: string;
    outcome?: StandingWorkFireView["outcome"];
    run?: string;
    status?: string;
  },
  // The memory each Bot holds, by Bot, like memory_list answers. The command's
  // rows name no Bot, so the fake keeps the entries under the Bot they belong
  // to. A test sets them directly; a removal takes one away.
  memories: {} as Record<string, MemoryEntry[]>,
  // The room each kind of memory one Bot has, like memory_list answers.
  memoryLimits: { ...MEMORY_LIMITS } as Record<MemoryKind, number>,
  // Every vendor the catalog knows, like catalog_list answers.
  vendors: [] as CatalogVendor[],
  // What the catalog's cache holds, like catalog_status answers.
  catalog: null as CatalogStatus | null,
  // The Users the Space lists, and the invitations that still admit one User
  // each. A create adds a pending invitation; its secret appears only in that
  // answer.
  users: defaultUsers() as User[],
  invitations: [] as Invitation[],
  invitationSeq: 0,
  // Whether a User receives the initial Bot, like `space_settings` answers.
  welcomeBot: true,
  // The caller's Primary Bot, like the User projection in `bot_list`.
  primaryBot: null as string | null,
  // Whether the Space offered its one initial Bot to this account.
  primaryBotInitialized: false,
  // Whether an Admin paused all Standing Work, like `space_settings` answers.
  standingWorkPaused: false,
  // Whether this Space runs managed Desktops. The fake starts without them so
  // the many Settings tests keep their Computers section.
  computersCapability: {
    desktops: false,
    limit: 3,
    used: 0,
    always_on: false,
  } as DesktopCapability,
  // The clients signed in as the account, and the one the caller reads through.
  // The session commands answer from the list, and only that id reads current.
  sessions: defaultSessions() as Session[],
  sessionId: "s2" as string | null,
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
  creates: [] as { name: string; computer?: string }[],
  resets: [] as string[],
  revoked: [] as string[],
  deviceApprovals: [] as string[],
  // The Hosted Computers the Space was asked to create, and the sharing
  // changes it was asked to make.
  computerCreates: [] as { name: string; sharing: Computer["sharing"] }[],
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
  computerUpdates: [] as { computer: string; sharing: Computer["sharing"] }[],
  // The rules the Space was asked to add and to remove.
  ruleAdds: [] as unknown[],
  ruleRemoves: [] as string[],
  // The memory removals the Space was asked for, in order: the Bot the entry
  // must belong to, and the entry.
  memoryRemoves: [] as { bot: string; memory: string }[],
  // The memory reads the Space is holding, oldest first. A test lets one answer
  // with `releaseMemoryRead`, so two reads can land out of the order they were
  // asked for.
  memoryHolds: [] as { release: () => void }[],
  // The Providers the Space connected and refreshed, the keys it replaced, the
  // Providers it removed, the Models made default, and every manual Provider
  // added with the complete arguments it sent.
  connects: [] as unknown[],
  providerAdds: [] as unknown[],
  refreshes: [] as string[],
  replaces: [] as { provider: string; api_key: string }[],
  removals: [] as string[],
  defaults: [] as string[],
  // The gates a test holds one command behind, by name, until it releases them.
  holds: {} as Record<string, Promise<void>[]>,
  // The catalog reads the Space was asked for.
  catalogRefreshes: 0,
  // Whether the next refresh replaced the catalog. An unchanged refresh still
  // leaves the directory available to read again.
  catalogRefreshChanged: true,
  // A command the Space refuses, with the error it answers. A test sets one to
  // see what the page does when the Space says no.
  refuse: {} as Record<string, Error | undefined>,
  // The client build the Space serves in its hello; null answers no release.
  helloRelease: null as string | null,
  // When set, the page's protocol is refused and every command fails with it.
  outdatedRelease: null as string | null,
  // The seq of the last event the client read.
  seq: 100,
  // Puts the Space back where a test expects to find it.
  reset() {
    space.inFlightMode = "steer";
    space.helloRelease = null;
    space.outdatedRelease = null;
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
    space.computer.asleep = false;
    space.computer.starting = false;
    space.otherComputer.kind = "local";
    space.otherComputer.online = false;
    space.otherComputer.name = "Laptop";
    space.otherComputer.sharing = "shared";
    space.otherComputer.space = false;
    space.otherComputer.workspace = "/other";
    space.otherComputer.id = "p9";
    space.otherComputer.screen = false;
    space.otherComputer.asleep = false;
    space.otherComputer.starting = false;
    space.computer.supports_grants = true;
    space.computer.supports_full_access = true;
    space.otherComputer.supports_grants = true;
    space.otherComputer.supports_full_access = true;
    space.computer.sandboxed = true;
    space.otherComputer.sandboxed = true;
    space.hostedComputer.sandboxed = true;
    space.hostedComputer.kind = "hosted";
    space.hostedComputer.name = "Space Computer";
    space.hostedComputer.sharing = "shared";
    space.hostedComputer.space = true;
    space.hostedComputer.screen = true;
    space.hostedComputer.online = true;
    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = false;
    // A test that created a Computer leaves the first three in place.
    space.computers = computers;
    space.bot.name = "Scout";
    space.bot.computer = "p1";
    space.bot.full_access = false;
    space.bot.manage_bots = false;
    space.bot.grants = [];
    space.bot.thinking = null;
    space.bot.model = null;
    space.bot.response_mode = "mentions";
    space.bot.usage = botUsageOf();
    space.bot.access = { kind: "owner_only" };
    space.otherBot.response_mode = "mentions";
    space.otherBot.usage = botUsageOf();
    space.otherBot.access = { kind: "owner_only" };
    space.otherBot.manage_bots = false;
    space.thirdBot.response_mode = "mentions";
    space.thirdBot.usage = botUsageOf();
    space.thirdBot.access = { kind: "owner_only" };
    space.thirdBot.manage_bots = false;
    space.sharedBot.response_mode = "mentions";
    space.sharedBot.usage = botUsageOf();
    space.sharedBot.access = { kind: "named", users: ["u1"] };
    space.sharedBot.name = "Aria";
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
    space.messages = [];
    space.otherMessages = [];
    space.searchAnswers = {};
    space.searches = [];
    space.searchDelay = null;
    space.chats = [chat];
    space.groups = [];
    space.boards = [];
    space.tasks = [];
    space.groupMessages = [];
    space.groupApprovals = [];
    space.groupCreates = [];
    space.groupMemberAdds = [];
    space.groupMemberRemoves = [];
    space.groupGrants = [];
    space.groupSubscriptions = [];
    space.groupGrantRevokes = [];
    space.groupThreads = [];
    space.threadReadDelay = null;
    space.groupLeaves = [];
    space.groupDeletes = [];
    space.boardCreates = [];
    space.boardUpdates = [];
    space.boardDeletes = [];
    space.groupBoardSets = [];
    space.taskCreates = [];
    space.taskPromotes = [];
    space.taskUpdates = [];
    space.taskCancels = [];
    space.taskReopens = [];
    space.notificationMutes = [];
    space.storedNotificationMutes = [];
    space.presenceReports = [];
    space.botDeletes = [];
    space.runConversations = {};
    space.runBots = {};
    space.extraBots = [];
    space.servers = [searchServer, reportServer, stdioServer];
    space.packages = [installedPackage];
    space.skills = [spaceSkill];
    space.browse = defaultBrowse();
    space.indexPreviews = {};
    space.lostIndexInstalls = new Map();
    space.indexInstallSource = null;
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
    space.chatDelay = null;
    space.pageLibraryDelay = null;
    space.handlers = null;
    space.runs = {};
    space.runShows = [];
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
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://provider", vendor: null },
    ];
    space.removals = [];
    space.models = [
      {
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
        is_default: true,
      },
    ];
    space.rules = [];
    space.standingWorkSupported = true;
    space.standingWork = [];
    space.standingHistory = {};
    space.standingUpdates = [];
    space.standingRemoves = [];
    space.standingRuns = [];
    space.standingHistoryReads = [];
    space.standingRunResult = null;
    space.memories = {};
    space.memoryLimits = { ...MEMORY_LIMITS };
    space.vendors = [];
    space.catalog = null;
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
    space.computerCreates = [];
    space.computerRenames = [];
    space.spaceQuotasUpdates = [];
    space.computerWakes = [];
    space.computerStops = [];
    space.adminComputers = [];
    space.adminStops = [];
    space.computerDeletes = [];
    space.computerUpdates = [];
    space.ruleAdds = [];
    space.ruleRemoves = [];
    space.memoryRemoves = [];
    space.connects = [];
    space.providerAdds = [];
    space.refreshes = [];
    space.defaults = [];
    space.catalogRefreshes = 0;
    space.catalogRefreshChanged = true;
    space.account.is_admin = true;
    space.account.role = "owner";
    space.users = defaultUsers();
    space.invitations = [];
    space.invitationSeq = 0;
    space.welcomeBot = true;
    space.primaryBot = null;
    space.primaryBotInitialized = false;
    initialBots = 0;
    space.standingWorkPaused = false;
    space.computersCapability = {
      desktops: false,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.sessions = defaultSessions();
    space.sessionId = "s2";
    space.loggedOut = null;
    space.logoutFails = false;
    space.redactInvitation = false;
    space.roleChanges = [];
    space.transfers = [];
    space.invitationRevokes = [];
    space.refuse = {};
    space.seq = 100;
    ruleGate = null;
    openBotShow?.();
    openBotShow = null;
    botShowGate = null;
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
  holdBotShow() {
    botShowGate = new Promise<void>((resolve) => {
      openBotShow = resolve;
    });
  },
  releaseBotShow() {
    openBotShow?.();
    openBotShow = null;
    botShowGate = null;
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
    space.packages = space.packages.filter((pkg) => pkg.plugin !== plugin);
    space.servers = space.servers.filter((server) => server.plugin !== plugin);
    space.skills = space.skills.filter((skill) => skill.plugin !== plugin);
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
  });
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
const commandShapeReady: Promise<CommandShape> = import("@/shared/api").then((ws) => {
  commandShape = ws.commandPayload;
  protocolError = ws.ProtocolError;
  return ws.commandPayload;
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
  onHello: ((release: string | null) => void) | null = null;
  onOutdated: ((release: string | null) => void) | null = null;

  supportsStandingWork(): boolean {
    return space.standingWorkSupported;
  }

  async subscribe(handlers: SubscriptionHandlers): Promise<void> {
    space.handlers = handlers;
    if (space.outdatedRelease !== null) this.onOutdated?.(space.outdatedRelease);
    this.onHello?.(space.helloRelease);
    this.onConnectionChange?.(true);
    // A real Space answers a subscribe with one snapshot frame, which a page
    // that asked for no cursor reads as its first page of the record.
    await Promise.resolve();
    handlers.onSnapshot?.([], "", false);
  }

  async close(): Promise<void> {
    space.handlers = null;
    this.onConnectionChange?.(false);
  }

  async command<T>(name: CommandCall["name"], args?: unknown, timeoutMs?: number): Promise<T> {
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
        return { user: account.id, in_flight_mode: space.inFlightMode } as T;
      case "preference_set": {
        const mode = (args as { in_flight_mode: InFlightMode }).in_flight_mode;
        space.inFlightMode = mode;
        return { user: account.id, in_flight_mode: mode } as T;
      }
      case "provider_list":
        return space.providers.map((known) => ({ ...known })) as T;
      case "model_list":
        return space.models.map((known) => ({ ...known })) as T;
      case "bot_list":
        // Each Chat's Bot answers, like the Space lists them, and a Bot the test
        // listed without a Chat comes after them. Only the Bots the caller may
        // use are listed, and each carries `viewer_chat`: the caller's own Chat
        // with it, or null.
        return [...space.chats.map((known) => botFor(known.bot)), ...space.extraBots]
          .filter(canUseBot)
          .map(viewerBot) as T;
      case "chat_list":
        // Like the Space's JSON, each answer carries its own copies, with what
        // the Space projects the Chat to be doing and the Run it follows.
        return space.chats.map((known) => project(known)) as T;
      case "group_list":
        return JSON.parse(
          JSON.stringify(
            space.groups.filter(
              (group) =>
                group.everyone !== undefined ||
                group.members.some(
                  (member) => member.member.kind === "user" && member.member.id === account.id,
                ),
            ),
          ),
        ) as T;
      case "notification_list":
        return {
          mutes: space.storedNotificationMutes.map((mute) => ({
            scope: { ...mute.scope },
            muted: mute.muted,
          })),
        } as T;
      case "notification_mute": {
        const asked = args as { scope: NotificationScope; muted: boolean };
        space.notificationMutes.push(asked);
        const stored = space.storedNotificationMutes.find((mute) =>
          sameNotificationScope(mute.scope, asked.scope),
        );
        if (stored) stored.muted = asked.muted;
        else space.storedNotificationMutes.push({ ...asked, scope: { ...asked.scope } });
        emit("neha.notification.muted", { user: account.id, ...asked });
        return asked as T;
      }
      case "presence_report": {
        const asked = args as { active: boolean; conversation: string | null };
        space.presenceReports.push(asked);
        return {} as T;
      }
      case "standing_work_list": {
        const asked = args as { bot: string };
        return JSON.parse(
          JSON.stringify(space.standingWork.filter((work) => work.bot === asked.bot)),
        ) as T;
      }
      case "standing_work_history": {
        const asked = args as { work: string; limit?: number | null };
        space.standingHistoryReads.push(asked);
        return JSON.parse(
          JSON.stringify((space.standingHistory[asked.work] ?? []).slice(0, asked.limit ?? 20)),
        ) as T;
      }
      case "standing_work_update": {
        const asked = args as StandingWorkUpdate;
        space.standingUpdates.push(asked);
        const current = space.standingWork.find((work) => work.work === asked.work);
        if (!current) throw refuseCommand("not_found", "no such Standing Work");
        const next: StandingWorkView = {
          ...current,
          ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
          ...(asked.trigger !== undefined && asked.trigger !== null
            ? { trigger: asked.trigger }
            : {}),
          ...(asked.prompt !== undefined && asked.prompt !== null ? { prompt: asked.prompt } : {}),
          ...(asked.paused !== undefined && asked.paused !== null
            ? { paused: asked.paused, next_due: asked.paused ? null : current.next_due }
            : {}),
        };
        space.standingWork = space.standingWork.map((work) =>
          work.work === asked.work ? next : work,
        );
        emit("neha.standing_work.updated", { ...asked });
        return { user: account.id, work: next } as T;
      }
      case "standing_work_remove": {
        const asked = args as { work: string };
        space.standingRemoves.push(asked.work);
        space.standingWork = space.standingWork.filter((work) => work.work !== asked.work);
        emit("neha.standing_work.removed", { work: asked.work });
        return { user: account.id, work: asked.work, removed: true } as T;
      }
      case "standing_work_run": {
        const asked = args as { work: string };
        space.standingRuns.push(asked.work);
        const result = space.standingRunResult ?? {
          work: asked.work,
          outcome: { kind: "started", run: "sr1" } as StandingWorkFireView["outcome"],
        };
        if (result.outcome) {
          emit("neha.standing_work.fired", {
            work: asked.work,
            scheduled_at: "2026-01-08T09:00:00.000Z",
            manual: true,
            outcome: result.outcome,
          });
        }
        return result as T;
      }
      case "group_show": {
        const asked = args as { group: string };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        return JSON.parse(JSON.stringify(known)) as T;
      }
      case "group_grant_set": {
        const asked = args as { group: string; principal: GroupPrincipal; role: GroupRole };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        if (asked.principal.kind === "user" && asked.principal.id === known.owner) {
          throw refuseCommand("invalid_argument", "the Group Owner's role is implicit");
        }
        if (asked.principal.kind === "bot" && asked.role !== "post") {
          throw refuseCommand("invalid_argument", "a Bot holds Post");
        }
        if (asked.principal.kind === "everyone" && asked.role === "manage") {
          throw refuseCommand("invalid_argument", "everyone holds Read or Post");
        }
        space.groupGrants.push(asked);
        if (asked.principal.kind === "everyone") {
          known.everyone = asked.role;
        } else {
          const member = known.members.find(
            (known) =>
              known.member.kind === asked.principal.kind && known.member.id === asked.principal.id,
          );
          if (member) member.role = asked.role;
          else {
            known.members.push({
              member: asked.principal,
              role: asked.role,
              ...(asked.principal.kind === "bot" ? { subscription: "mentions" as const } : {}),
            });
          }
        }
        emit("neha.group.grant_set", { ...asked });
        return { ...asked, group: known.id, user: account.id } as T;
      }
      case "group_bot_subscribe": {
        const asked = args as {
          group: string;
          bot: string;
          subscription: "mentions" | "new_threads";
        };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        const member = known.members.find(
          (entry) => entry.member.kind === "bot" && entry.member.id === asked.bot,
        );
        if (!member) throw refuseCommand("not_found", "no such Bot");
        space.groupSubscriptions.push(asked);
        member.subscription = asked.subscription;
        return {} as T;
      }
      case "group_grant_revoke": {
        const asked = args as { group: string; principal: GroupPrincipal };
        const known = space.groups.find((group) => group.id === asked.group);
        if (!known) throw refuseCommand("not_found", "no such Group");
        space.groupGrantRevokes.push(asked);
        if (asked.principal.kind === "everyone") delete known.everyone;
        else {
          known.members = known.members.filter(
            (member) =>
              member.member.kind !== asked.principal.kind ||
              member.member.id !== asked.principal.id,
          );
        }
        emit("neha.group.grant_revoked", { ...asked });
        return { group: known.id, principal: asked.principal, user: account.id } as T;
      }
      case "board_create": {
        const asked = args as { name: string; claimants: string[]; tags: string[] };
        if (asked.name.trim() === "")
          throw refuseCommand("invalid_argument", "a Board needs a name");
        space.boardCreates.push(asked);
        const board: BoardView = {
          board: nextBoardId(),
          owner: account.id,
          name: asked.name.trim(),
          claimants: [...asked.claimants],
          tags: [...asked.tags],
          created: "2026-01-01T00:00:00.000Z",
        };
        space.boards = [...space.boards, board];
        emit("neha.board.created", {
          board: board.board,
          owner: board.owner,
          name: board.name,
          claimants: board.claimants,
          tags: board.tags,
        });
        return { board: board.board } as T;
      }
      case "board_update": {
        const asked = args as {
          board: string;
          name?: string | null;
          claimants?: string[] | null;
          tags?: string[] | null;
        };
        const known = space.boards.find((board) => board.board === asked.board);
        if (!known) throw refuseCommand("not_found", "no such Board");
        if (known.owner !== account.id) {
          throw refuseCommand("forbidden", "only the Board owner changes it");
        }
        space.boardUpdates.push(asked);
        const next: BoardView = {
          ...known,
          ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
          ...(asked.claimants !== undefined && asked.claimants !== null
            ? { claimants: [...asked.claimants] }
            : {}),
          ...(asked.tags !== undefined && asked.tags !== null ? { tags: [...asked.tags] } : {}),
        };
        space.boards = space.boards.map((board) => (board.board === next.board ? next : board));
        emit("neha.board.updated", {
          board: next.board,
          ...(asked.name !== undefined && asked.name !== null ? { name: next.name } : {}),
          ...(asked.claimants !== undefined && asked.claimants !== null
            ? { claimants: next.claimants }
            : {}),
          ...(asked.tags !== undefined && asked.tags !== null ? { tags: next.tags } : {}),
        });
        return { board: next.board } as T;
      }
      case "board_delete": {
        const asked = args as { board: string };
        const known = space.boards.find((board) => board.board === asked.board);
        if (!known) throw refuseCommand("not_found", "no such Board");
        if (known.owner !== account.id) {
          throw refuseCommand("forbidden", "only the Board owner deletes it");
        }
        space.boardDeletes.push(asked.board);
        space.boards = space.boards.filter((board) => board.board !== asked.board);
        for (const group of space.groups) {
          if (group.board_id === asked.board) delete group.board_id;
        }
        emit("neha.board.deleted", { board: asked.board });
        return { board: asked.board } as T;
      }
      case "board_list":
        return JSON.parse(
          JSON.stringify(
            space.boards.filter(
              (board) =>
                board.owner === account.id ||
                account.is_admin ||
                space.groups.some((group) => group.board_id === board.board && readsGroup(group)),
            ),
          ),
        ) as T;
      case "board_show": {
        const asked = args as { board: string };
        const known = space.boards.find((board) => board.board === asked.board);
        const readable =
          known &&
          (known.owner === account.id ||
            account.is_admin ||
            space.groups.some((group) => group.board_id === known.board && readsGroup(group)));
        if (!readable) throw refuseCommand("not_found", "no such Board");
        return JSON.parse(JSON.stringify(known)) as T;
      }
      case "group_board_set": {
        const asked = args as { group: string; board?: string | null };
        const group = space.groups.find((known) => known.id === asked.group);
        if (!group) throw refuseCommand("not_found", "no such Group");
        if (groupRole(group) !== "manage") {
          throw refuseCommand("forbidden", "only a Group manager attaches a Board");
        }
        if (asked.board && !space.boards.some((board) => board.board === asked.board)) {
          throw refuseCommand("not_found", "no such Board");
        }
        space.groupBoardSets.push(asked);
        if (asked.board) group.board_id = asked.board;
        else delete group.board_id;
        emit("neha.group.board_set", {
          group: group.id,
          ...(asked.board ? { board: asked.board } : {}),
        });
        return { group: group.id, board: asked.board ?? null } as T;
      }
      case "task_create": {
        const asked = args as {
          group: string;
          text: string;
          assignee?: string | null;
          tags: string[];
          needs: string[];
        };
        const group = space.groups.find((known) => known.id === asked.group);
        if (!group) throw refuseCommand("not_found", "no such Group");
        requireGroupPost(group);
        if (asked.assignee) {
          const member = group.members.find(
            (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
          );
          if (member?.role !== "post") {
            throw refuseCommand("invalid_argument", "the assignee cannot post in the Group");
          }
          if (!canUseBot(botFor(asked.assignee))) {
            throw refuseCommand("invalid_argument", "the User cannot use the assignee");
          }
        }
        for (const need of asked.needs) {
          const known = space.tasks.find((task) => task.task === need);
          if (!known || known.group !== group.id || known.state === "canceled") {
            throw refuseCommand("invalid_argument", "a need is a Task in the Group");
          }
        }
        space.taskCreates.push(asked);
        const root = addTaskMessage(group, asked.text);
        const task: TaskView = {
          task: nextTaskId(),
          group: group.id,
          root_message: root.id,
          thread: root.id,
          owner: account.id,
          assignee: asked.assignee ?? null,
          tags: [...asked.tags],
          needs: [...asked.needs],
          state: asked.needs.every((need) =>
            space.tasks.some((known) => known.task === need && known.state === "completed"),
          )
            ? "ready"
            : "waiting",
          active_run: null,
          claimed_by: null,
          created: root.at,
          changed_seq: root.seq,
        };
        space.tasks = [...space.tasks, task];
        emit("neha.task.created", {
          task: task.task,
          group: task.group,
          root_message: task.root_message,
          owner: task.owner,
          ...(task.assignee ? { assignee: task.assignee } : {}),
          tags: task.tags,
          needs: task.needs,
          state: task.state,
        });
        if (task.assignee) {
          addTaskMessage(group, "Assigned to the Bot.", root.id);
        }
        return { task: task.task, message: root.id, state: task.state } as T;
      }
      case "task_promote": {
        const asked = args as {
          message: string;
          assignee?: string | null;
          tags: string[];
          needs: string[];
        };
        const root = space.groupMessages.find((message) => message.id === asked.message);
        if (!root) throw refuseCommand("not_found", "no such Message");
        if (root.reply_to)
          throw refuseCommand("invalid_argument", "only a root Message becomes a Task");
        const group = space.groups.find((known) => known.id === root.chat);
        if (!group) throw refuseCommand("invalid_argument", "a Task belongs to a Group");
        requireGroupPost(group);
        if (asked.assignee) {
          const member = group.members.find(
            (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
          );
          if (member?.role !== "post") {
            throw refuseCommand("invalid_argument", "the assignee cannot post in the Group");
          }
          if (!canUseBot(botFor(asked.assignee))) {
            throw refuseCommand("invalid_argument", "the User cannot use the assignee");
          }
        }
        for (const need of asked.needs) {
          const known = space.tasks.find((task) => task.task === need);
          if (!known || known.group !== group.id || known.state === "canceled") {
            throw refuseCommand("invalid_argument", "a need is a Task in the Group");
          }
        }
        space.taskPromotes.push(asked);
        const existing = space.tasks.find((task) => task.root_message === root.id);
        if (existing) return JSON.parse(JSON.stringify(requireTask(existing))) as T;
        const task: TaskView = {
          task: nextTaskId(),
          group: group.id,
          root_message: root.id,
          thread: root.thread_id ?? root.id,
          owner: account.id,
          assignee: asked.assignee ?? null,
          tags: [...asked.tags],
          needs: [...asked.needs],
          state: asked.needs.every((need) =>
            space.tasks.some((known) => known.task === need && known.state === "completed"),
          )
            ? "ready"
            : "waiting",
          active_run: null,
          claimed_by: null,
          created: root.at,
          changed_seq: root.seq,
        };
        space.tasks = [...space.tasks, task];
        emit("neha.task.created", {
          task: task.task,
          group: task.group,
          root_message: task.root_message,
          owner: task.owner,
          ...(task.assignee ? { assignee: task.assignee } : {}),
          tags: task.tags,
          needs: task.needs,
          state: task.state,
        });
        if (task.assignee) {
          addTaskMessage(group, "Assigned to the Bot.", root.id);
        }
        return { task: task.task, message: root.id, state: task.state } as T;
      }
      case "task_update": {
        const asked = args as {
          task: string;
          clear_assignee?: boolean;
          assignee?: string | null;
          tags?: string[] | null;
          needs?: string[] | null;
        };
        const known = space.tasks.find((task) => task.task === asked.task);
        if (!known) throw refuseCommand("not_found", "no such Task");
        requireTaskManager(known);
        const group = space.groups.find((candidate) => candidate.id === known.group);
        if (!group) throw refuseCommand("not_found", "no such Group");
        if (asked.clear_assignee && asked.assignee) {
          throw refuseCommand(
            "invalid_argument",
            "a Task can name or clear its assignee, not both",
          );
        }
        if (asked.assignee) {
          const member = group.members.find(
            (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
          );
          if (member?.role !== "post") {
            throw refuseCommand("invalid_argument", "the assignee cannot post in the Group");
          }
          if (!canUseBot(botFor(asked.assignee))) {
            throw refuseCommand("invalid_argument", "the User cannot use the assignee");
          }
        }
        if (asked.needs?.includes(asked.task)) {
          throw refuseCommand("invalid_argument", "a Task cannot need itself");
        }
        for (const need of asked.needs ?? []) {
          if (!space.tasks.some((task) => task.task === need && task.group === group.id)) {
            throw refuseCommand("invalid_argument", "a need is a Task in the Group");
          }
        }
        space.taskUpdates.push(asked);
        const next: TaskView = {
          ...known,
          ...(asked.clear_assignee ? { assignee: null } : {}),
          ...(asked.assignee ? { assignee: asked.assignee } : {}),
          ...(asked.tags !== undefined && asked.tags !== null ? { tags: [...asked.tags] } : {}),
          ...(asked.needs !== undefined && asked.needs !== null ? { needs: [...asked.needs] } : {}),
          changed_seq: String(space.seq + 1),
        };
        next.state = taskState(next);
        space.tasks = space.tasks.map((task) => (task.task === next.task ? next : task));
        emit("neha.task.updated", {
          task: next.task,
          ...(asked.clear_assignee ? { clear_assignee: true } : {}),
          ...(asked.assignee ? { assignee: asked.assignee } : {}),
          ...(asked.tags !== undefined && asked.tags !== null ? { tags: next.tags } : {}),
          ...(asked.needs !== undefined && asked.needs !== null ? { needs: next.needs } : {}),
        });
        if (next.state !== known.state) {
          emit("neha.task.state_changed", {
            task: next.task,
            state: next.state,
            by: next.owner,
          });
        }
        if (asked.assignee) addTaskMessage(group, "Assigned to the Bot.", next.root_message);
        return { task: next.task } as T;
      }
      case "task_list": {
        const asked = (args ?? {}) as { group?: string | null; board?: string | null };
        if (asked.group) {
          const group = space.groups.find((known) => known.id === asked.group);
          if (!group || !readsGroup(group)) throw refuseCommand("not_found", "no such Group");
        }
        let tasks = space.tasks.filter((task) => {
          const group = space.groups.find((known) => known.id === task.group);
          return group !== undefined && readsGroup(group);
        });
        if (asked.group) tasks = tasks.filter((task) => task.group === asked.group);
        else if (asked.board) {
          const board = space.boards.find((known) => known.board === asked.board);
          if (!board) throw refuseCommand("not_found", "no such Board");
          tasks = tasks.filter(
            (task) =>
              space.groups.some(
                (group) => group.id === task.group && group.board_id === board.board,
              ) &&
              (board.tags.length === 0 || task.tags.some((tag) => board.tags.includes(tag))),
          );
        }
        tasks = [...tasks].sort((left, right) =>
          `${left.created}:${left.task}`.localeCompare(`${right.created}:${right.task}`),
        );
        return JSON.parse(JSON.stringify(tasks)) as T;
      }
      case "task_show": {
        const asked = args as { task: string };
        const known = space.tasks.find((task) => task.task === asked.task);
        if (!known) throw refuseCommand("not_found", "no such Task");
        return JSON.parse(JSON.stringify(requireTask(known))) as T;
      }
      case "task_cancel": {
        const asked = args as { task: string };
        const known = space.tasks.find((task) => task.task === asked.task);
        if (!known) throw refuseCommand("not_found", "no such Task");
        requireTaskManager(known);
        if (["completed", "failed", "canceled"].includes(known.state)) {
          throw refuseCommand(
            "invalid_argument",
            "a finished or canceled Task cannot be canceled again",
          );
        }
        space.taskCancels.push(asked.task);
        const next: TaskView = {
          ...known,
          state: "canceled",
          active_run: null,
          claimed_by: null,
          changed_seq: String(space.seq + 1),
        };
        space.tasks = space.tasks.map((task) => (task.task === next.task ? next : task));
        emit("neha.task.state_changed", {
          task: next.task,
          state: next.state,
          by: account.id,
        });
        return { task: next.task, state: next.state } as T;
      }
      case "task_reopen": {
        const asked = args as { task: string };
        const known = space.tasks.find((task) => task.task === asked.task);
        if (!known) throw refuseCommand("not_found", "no such Task");
        requireTask(known);
        if (known.owner !== account.id) {
          throw refuseCommand("forbidden", "only the Task owner reopens it");
        }
        if (known.state !== "completed" && known.state !== "failed") {
          throw refuseCommand(
            "invalid_argument",
            "only a completed or failed Task can be reopened",
          );
        }
        space.taskReopens.push(asked.task);
        const next: TaskView = {
          ...known,
          state: "ready",
          active_run: null,
          claimed_by: null,
          changed_seq: String(space.seq + 1),
        };
        space.tasks = space.tasks.map((task) => (task.task === next.task ? next : task));
        emit("neha.task.state_changed", {
          task: next.task,
          state: next.state,
          by: account.id,
        });
        return { task: next.task, state: next.state } as T;
      }
      case "group_threads_list": {
        const asked = args as { group: string };
        return JSON.parse(
          JSON.stringify(
            space.groupThreads.filter((summary) => summary.thread.chat === asked.group),
          ),
        ) as T;
      }
      case "group_create": {
        const asked = args as { name: string; users?: string[]; bots?: string[]; public?: boolean };
        space.groupCreates.push(asked);
        const id = `g${space.groups.length + 1}`;
        const group: Group = {
          id,
          owner: account.id,
          name: asked.name,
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
        emit("neha.group.created", { group: id, owner: account.id, name: asked.name });
        for (const member of group.members.slice(1)) {
          emit("neha.group.member_added", {
            group: id,
            member: member.member,
            added_by: account.id,
          });
        }
        return { group: id, created: true } as T;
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
        return { group: known.id } as T;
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
        return { group: known.id, user: account.id } as T;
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
        return { group: known.id, deleted: true, user: account.id } as T;
      }
      case "conversation_read": {
        const asked = args as { conversation: string; thread?: string };
        const snapshot = space.groupMessages.filter(
          (message) =>
            message.chat === asked.conversation &&
            (asked.thread === undefined ||
              message.thread_id === asked.thread ||
              message.id === asked.thread),
        );
        if (asked.thread && space.threadReadDelay) await space.threadReadDelay();
        return JSON.parse(JSON.stringify(snapshot)) as T;
      }
      case "search": {
        const asked = args as { query: string };
        space.searches.push(asked as unknown as Record<string, unknown>);
        if (space.searchDelay) await space.searchDelay();
        return (space.searchAnswers[asked.query] ?? { groups: [] }) as T;
      }
      case "chat_read": {
        const asked = args as { chat: string };
        // The answer describes the record as it was when the read was sent, so
        // a held answer can be overtaken by a live event a test fires while it
        // waits. Like the Space's JSON, each answer carries its own copies: a
        // page that keys rows by object identity must keep its own state
        // across a refresh that answers with the same record.
        const snapshot =
          asked.chat === space.chat.id ? [...space.messages] : [...space.otherMessages];
        await space.chatDelay?.(asked.chat);
        return JSON.parse(JSON.stringify(snapshot)) as T;
      }
      case "file_list":
        return [...space.files] as T;
      case "page_show": {
        const asked = args as { page: string };
        space.pageShows.push(asked.page);
        const known = space.pages.find((page) => page.id === asked.page);
        // A Page the caller may not read and a Page that does not exist get the
        // same refusal, as the Space answers both.
        if (!known || space.pagePrivate[asked.page] === true) {
          throw refuseCommand("not_found", "no such Page");
        }
        return copyPage(known) as T;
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
        const answer: PageLibraryView = { bot: asked.bot, pages, files };
        return answer as T;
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
        return copyPage(next) as T;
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
        return copyPage(next) as T;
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
        return { page: known.id } as T;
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
        return [...chatCards, ...groupCards] as T;
      }
      case "question_list": {
        const asked = args as { conversation: string };
        if (questionGate) await questionGate;
        return JSON.parse(
          JSON.stringify(
            space.questions.filter((question) => question.chat === asked.conversation),
          ),
        ) as T;
      }
      case "computer_list":
        return space.computers.map((known) => ({ ...known })) as T;
      case "computer_capabilities": {
        const used = space.computers.filter(
          (known) => known.owner === space.account.id && known.kind === "hosted" && !known.space,
        ).length;
        const space_used = space.computers.filter(
          (known) => known.kind === "hosted" && !known.space,
        ).length;
        return { ...space.computersCapability, used, space_used } as T;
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
        return { computers } as T;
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
          computer: { ...known, bots: known.bots.map((bot) => ({ ...bot })) },
        } as T;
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
        return { computer: { ...known } } as T;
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
        return { computer: { ...known } } as T;
      }
      case "computer_delete": {
        const asked = args as { computer: string };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw refuseCommand("not_found", "no such Computer");
        space.computerDeletes.push(asked.computer);
        space.computers = space.computers.filter((entry) => entry.id !== asked.computer);
        space.adminComputers = space.adminComputers.filter((entry) => entry.id !== asked.computer);
        return { computer: asked.computer } as T;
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
          asleep: space.computersCapability.desktops,
          starting: false,
          supports_grants: false,
          supports_full_access: false,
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
        return { ...created } as T;
      }
      case "computer_update": {
        const asked = args as { computer: string; sharing: Computer["sharing"] };
        const known = space.computers.find((entry) => entry.id === asked.computer);
        if (!known) throw new Error("the fake Space has no such Computer");
        space.computerUpdates.push(asked);
        known.sharing = asked.sharing;
        emit("neha.computer.updated", { computer: known.id, sharing: known.sharing });
        return { ...known } as T;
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
        return { ...known } as T;
      }
      case "bot_show": {
        const asked = args as { bot: string };
        if (botShowGate) await botShowGate;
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
        } as T;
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
        return viewerBot(known) as T;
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
          return { chat: project(held), user: space.account.id, created: false } as T;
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
        return { chat: project(opened), user: space.account.id, created: true } as T;
      }
      case "bot_create": {
        // A Bot answers with itself, its Computer, and its Chat, and the Space
        // records the create as its own two events, so the client hears about
        // its own write and reads the workspace again.
        const asked = args as { name?: string; computer?: string; picture?: Bot["picture"] };
        const name = (asked.name ?? "").trim();
        if (name === "") throw new Error("a Bot needs a name");
        if (createGate) await createGate;
        space.creates.push({
          name,
          ...(asked.computer === undefined ? {} : { computer: asked.computer }),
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
          computer: target.id,
          chat: chatId,
          created: new Date().toISOString(),
          access: { kind: "owner_only" },
          manage_bots: false,
          full_access: false,
          grants: [],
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
          chat: chatId,
          picture: asked.picture,
          manage_bots: false,
        });
        emit("neha.chat.created", { chat: chatId, owner: "u1", bot: id });
        return {
          bot: { ...created },
          computer: { ...target },
          // The answer names the Chat by identity, the way the Space does: it
          // had not projected the Chat when it wrote the answer, so the Bot's
          // own answer is what projects it.
          chat: { id: chatId, owner: "u1", bot: id },
        } as T;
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
        if (typeof asked.full_access === "boolean") {
          known.full_access = asked.full_access;
          changed.full_access = asked.full_access;
        }
        if (typeof asked.manage_bots === "boolean") {
          known.manage_bots = asked.manage_bots;
          changed.manage_bots = known.manage_bots;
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
        return { ...known, user: "u1" } as T;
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
        return { bot: asked.bot, deleted: true, user: account.id } as T;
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
        return { bot: { ...known }, from: { ...computerFor(from) }, to: { ...target } } as T;
      }
      case "computer_reset": {
        const asked = args as { computer: string };
        space.resets.push(asked.computer);
        return { computer: asked.computer } as T;
      }
      case "device_approve": {
        const asked = args as { code: string };
        space.deviceApprovals.push(asked.code);
        return { account: { id: "a1", display_name: "Ada", is_admin: true } } as T;
      }
      case "computer_revoke": {
        const asked = args as { computer: string };
        space.revoked.push(asked.computer);
        return { id: asked.computer, kind: "local", online: false } as T;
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
          })) as T;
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
        return rule as T;
      }
      case "rule_remove": {
        const asked = args as { rule: string };
        space.ruleRemoves.push(asked.rule);
        space.rules = space.rules.filter((known) => known.rule !== asked.rule);
        emit("neha.rule.removed", { rule: asked.rule });
        return { rule: asked.rule } as T;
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
        return answer as T;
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
        return { memory: asked.memory, user: "u1" } as T;
      }
      case "vault_list":
      case "vault_remove":
      case "vault_update":
      case "vault_replace":
      case "vault_submit":
      case "vault_decline":
        return vault.command<T>(name, args);
      case "catalog_list":
        return space.vendors.map((known) => ({ ...known })) as T;
      case "catalog_status":
        return space.catalog ? ({ ...space.catalog } as T) : (null as T);
      case "catalog_refresh": {
        // A refresh reads the catalog again, which replaces the cache it holds.
        space.catalogRefreshes += 1;
        space.catalog = {
          ...(space.catalog ?? {
            source: "https://models.dev/api.json",
            builtin: false,
            etag: null,
            fetched_at: null,
            checked_at: null,
            age_seconds: null,
            stale: false,
            provider_count: 0,
            cache_path: "/home/catalog.json",
            model_count: 0,
          }),
          source: "https://models.dev/api.json",
          builtin: false,
          fetched_at: 1_764_000_000,
          checked_at: 1_764_000_000,
          age_seconds: 1,
          stale: false,
        };
        return { status: { ...space.catalog }, changed: space.catalogRefreshChanged } as T;
      }
      case "provider_add": {
        // The browser's onboarding connects a manual Provider: a current Space
        // records each Model with an explicit null mapping until an Admin sets
        // one.
        const asked = args as {
          protocol: string;
          base_url: string;
          api_key: string;
          models: {
            name: string;
            context_limit: number;
            max_output: number;
            reads_images?: boolean;
          }[];
          default_model?: string | null;
        };
        space.providerAdds.push(asked);
        const defaultIndex =
          asked.default_model === undefined || asked.default_model === null
            ? 0
            : asked.models.findIndex((spec) => spec.name === asked.default_model);
        const provider: Provider = {
          id: `v${space.providers.length + 1}`,
          protocol: asked.protocol,
          base_url: asked.base_url,
          vendor: null,
        };
        const added: Model[] = asked.models.map((spec, index) => ({
          id: `m${space.models.length + index + 1}`,
          provider: provider.id,
          name: spec.name,
          context_limit: spec.context_limit,
          max_output: spec.max_output,
          reads_images: spec.reads_images ?? false,
          thinks: false,
          tools: true,
          thinking: null,
          thinking_levels: [],
          is_default: index === defaultIndex,
        }));
        // A Provider write makes one of its Models the Space default, so the
        // previous default loses that marker in the same answer.
        space.providers = [...space.providers, provider];
        space.models = [
          ...space.models.map((known) =>
            known.is_default ? { ...known, is_default: false } : known,
          ),
          ...added,
        ];
        // The fake answers reads synchronously. Let the first-Bot offer change
        // the lists before this event asks the client to read them, so its
        // workspace read sees the same state an asynchronous Space would.
        ensureInitialBot();
        emit("neha.provider.added", { provider: provider.id });
        return { provider: provider.id, protocol: provider.protocol, models: added } as T;
      }
      case "provider_connect": {
        const asked = args as Record<string, unknown> & { vendor: string; api_key: string };
        space.connects.push(asked);
        const vendor = space.vendors.find((known) => known.id === asked.vendor);
        const provider: Provider = {
          id: `v${space.providers.length + 1}`,
          protocol:
            vendor?.protocol ?? (asked.protocol as Provider["protocol"]) ?? "chat_completions",
          base_url: (asked.base_url as string) ?? vendor?.api ?? "http://vendor",
          vendor: asked.vendor,
        };
        space.providers = [...space.providers, provider];
        const model: Model = {
          id: `m-${provider.id}`,
          provider: provider.id,
          name: "Atlas",
          context_limit: 128_000,
          max_output: 8_192,
          reads_images: false,
          thinks: false,
          tools: true,
          thinking: null,
          thinking_levels: [],
          is_default: true,
        };
        space.models = [...space.models, model];
        emit("neha.provider.added", { provider: provider.id });
        ensureInitialBot();
        return { provider, models: [model] } as T;
      }
      case "provider_update": {
        const asked = args as { provider: string; api_key: string };
        space.replaces.push({ provider: asked.provider, api_key: asked.api_key });
        emit("neha.provider.key_replaced", { provider: asked.provider });
        return { provider: asked.provider } as T;
      }
      case "provider_remove": {
        const asked = args as { provider: string };
        space.removals.push(asked.provider);
        space.providers = space.providers.filter((known) => known.id !== asked.provider);
        space.models = space.models.filter((known) => known.provider !== asked.provider);
        emit("neha.provider.removed", { provider: asked.provider });
        return { provider: asked.provider } as T;
      }
      case "provider_refresh": {
        const asked = args as { provider: string };
        space.refreshes.push(asked.provider);
        emit("neha.provider.models_updated", { provider: asked.provider });
        return { provider: asked.provider, models: [] } as T;
      }
      case "model_default": {
        const asked = args as { model: string };
        space.defaults.push(asked.model);
        space.models = space.models.map((known) => ({
          ...known,
          is_default: known.id === asked.model,
        }));
        const chosen = space.models.find((known) => known.id === asked.model);
        const provider = chosen?.provider ?? "";
        // The Provider's Models changed, so the page hears about it.
        emit("neha.provider.models_updated", { provider });
        // A Space that gains its first default Model offers the initial Bot.
        ensureInitialBot();
        return {
          provider,
          models: space.models
            .filter((known) => known.provider === provider)
            .map((known) => ({ ...known })),
          default_model: asked.model,
        } as T;
      }
      case "model_thinking_set": {
        const asked = args as {
          model: string;
          levels?: { level: ThinkingLevel; api?: string | null }[];
        };
        const known = space.models.find((entry) => entry.id === asked.model);
        if (known) {
          // A reset restores a mapping only for a Model that had one; a Model
          // the Space records without one stays a nonthinking Model.
          known.thinking =
            asked.levels === undefined
              ? known.thinking === null
                ? null
                : {
                    levels: (["off", "minimal", "low", "medium", "high", "max"] as const).map(
                      (level) => ({ level, api: level === "off" ? null : level }),
                    ),
                  }
              : {
                  levels: asked.levels.map(({ level, api }) => ({
                    level,
                    api: api ?? null,
                  })),
                };
          known.thinks = known.thinking?.levels.some((option) => option.level !== "off") ?? false;
          known.thinking_levels =
            known.thinking?.levels
              .map((option) => option.level)
              .filter((level) => level !== "off") ?? [];
          space.models = [...space.models];
          emit("neha.provider.models_updated", { provider: known.provider });
        }
        return {
          provider: known?.provider ?? "",
          models: space.models
            .filter((entry) => entry.provider === known?.provider)
            .map((entry) => ({ ...entry })),
          default_model: space.models.find((entry) => entry.is_default)?.id ?? null,
        } as T;
      }
      case "message_send": {
        if (sendGate) await sendGate;
        try {
          const sent = args as {
            chat: string;
            text: string;
            file?: string;
            mentions?: string[];
            all_bots?: boolean;
            reply_to?: string;
            in_flight_mode?: InFlightMode;
          };
          space.sent.push(sent);
          space.sends += 1;
          const group = space.groups.find((known) => known.id === sent.chat);
          if (group) {
            const memberBots = group.members.flatMap((known) =>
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
            const message: Message = {
              id: `gm${space.groupMessages.length + 1}`,
              chat: group.id,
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
            };
            space.groupMessages.push(message);
            recordGroupThread(group, message);
            for (const queued of runs) {
              space.runs[queued.run] = { status: "queued", position: queued.position };
              space.runConversations[queued.run] = group.id;
              space.runBots[queued.run] = queued.bot;
            }
            emit("neha.message.added", {
              chat: group.id,
              message: message.id,
              text: message.text,
              file: message.file,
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
            } as T;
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
          const message: Message = {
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
              ? [{ kind: "steered", bot: chatBot, run: workingRun }]
              : [{ kind: "queued", bot: chatBot, run, position }],
          } as T;
        } finally {
          space.sendsDone += 1;
        }
      }
      case "approval_decide": {
        const decided = args as { approval: string; allow: boolean; lasting: boolean };
        space.decisions.push(decided);
        try {
          if (decideGate) await decideGate;
          const waiting = space.approvals.find((known) => known.approval === decided.approval);
          if (space.expiredCommands.includes("approval_decide"))
            return {
              approval: decided.approval,
              run: waiting?.run ?? "r0",
              status: "expired",
            } as T;
          if (waiting) space.approvals = space.approvals.filter((known) => known !== waiting);
          const groupCard = space.groupApprovals.find(
            (known) => known.approval === decided.approval,
          );
          if (groupCard && "run" in groupCard) {
            space.groupApprovals = space.groupApprovals.map((known) =>
              known.approval === decided.approval ? { ...known, decided: decided.allow } : known,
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
          });
          return {
            approval: decided.approval,
            run: waiting?.run ?? (groupCard && "run" in groupCard ? groupCard.run : "r0"),
            status: decided.allow ? "allowed" : "denied",
          } as T;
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
            status: "expired",
          } as T;
        space.questions = space.questions.map((known) =>
          known.question === asked.question ? { ...known, decision: asked.decision } : known,
        );
        emit("neha.question.decided", {
          question: asked.question,
          run: question?.run ?? "r0",
          user: account.id,
          decision: asked.decision,
        });
        return { question: asked.question, run: question?.run ?? "r0" } as T;
      }
      case "run_stop": {
        const stopped = args as { run: string };
        space.stoppedRuns.push(stopped.run);
        const known = space.runs[stopped.run] ?? { status: "succeeded" };
        if (known.status === "cancelled") {
          return { run: stopped.run, status: "cancelled" } as T;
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
        return { run: stopped.run, status: "cancelled" } as T;
      }
      case "takeover_decide": {
        const decided = args as { run: string; request: string; take_control: boolean };
        space.takeovers.push(decided);
        const override = space.takeoverReply;
        if (override) {
          return { run: decided.run, user: "u1", ...override } as T;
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
            run_status: "waiting",
            waiting,
          } as T;
        }
        // Not now (or a withdrawal) ends the request and the Run continues.
        delete space.waiting[decided.run];
        return {
          run: decided.run,
          user: "u1",
          status: "declined",
          run_status: "running",
          waiting: null,
        } as T;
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
          position: known.position,
          approval: known.status === "waiting" ? (known.approval ?? null) : null,
          reply: null,
          error: known.error ?? null,
          usage: known.usage ?? null,
          usage_seq: usageSeq,
          steps: known.steps ?? [],
          actions: known.actions ?? [],
          plan: known.plan ?? [],
          waiting: space.waiting[requested] ?? null,
        } as T;
      }
      case "mcp_list": {
        if (listGate) await listGate;
        return space.servers.map((server) => ({ ...server })) as T;
      }
      case "mcp_add": {
        const asked = args as {
          name: string;
          url: string;
          scope: "space" | "user";
          credential?: string;
        };
        space.sent.push(asked);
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
        };
        space.servers = [...space.servers, added];
        return {
          server: added.server,
          name: added.name,
          url: added.url,
          scope: added.scope,
          user: account.id,
          by: account.id,
          connected,
        } as T;
      }
      case "mcp_connect": {
        const asked = args as { server: string; credential?: string };
        space.sent.push(asked);
        // The caller's credential is personal: a Space server keeps its own
        // credential too, while a User's server has only this one.
        space.servers = space.servers.map((server) =>
          server.server === asked.server
            ? {
                ...server,
                connected: true,
                credential: server.scope === "space" ? "space-and-user" : "user",
              }
            : server,
        );
        return { server: asked.server, connected: true } as T;
      }
      case "mcp_remove": {
        const asked = args as { server: string };
        space.sent.push(asked);
        const removed = space.servers.find((server) => server.server === asked.server);
        space.servers = space.servers.filter((server) => server.server !== asked.server);
        return { server: asked.server, name: removed?.name ?? "server", user: account.id } as T;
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
          done: false,
        };
        space.signInState = "pending";
        space.signIns = [...space.signIns, started];
        space.signInStates[started.id] = "pending";
        return { sign_in: started.id, url: bindUrl(started.id) } as T;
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
                scope: "space",
                user: null,
                by: account.id,
                by_name: account.display_name,
                connected: true,
                credential: "space",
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
        } as T;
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
        return { bot: asked.bot, server: asked.server, name: serverName ?? "server" } as T;
      }
      case "skill_list": {
        if (listGate) await listGate;
        return space.skills.map((skill) => ({ ...skill })) as T;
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
        } as T;
      }
      case "skill_remove": {
        const asked = args as { skill: string };
        space.sent.push(asked);
        const removed = space.skills.find((skill) => skill.id === asked.skill);
        space.skills = space.skills.filter((skill) => skill.id !== asked.skill);
        return { skill: asked.skill, name: removed?.name ?? "skill" } as T;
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
        } as T;
      }
      case "plugin_list": {
        if (listGate) await listGate;
        return space.packages.map((plugin) => ({ ...plugin })) as T;
      }
      case "plugin_detail": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        if (detailGate) await detailGate;
        const known = space.packages.find((plugin) => plugin.plugin === asked.plugin);
        if (!known) throw refuseCommand("not_found", "no such package");
        return packageView(known) as T;
      }
      case "plugin_browse": {
        // Like the Space's answer, every row is its own copy, in the order the
        // indexes and their packages were configured.
        const asked = args as { refresh: boolean };
        space.sent.push(asked);
        if (browseGate) await browseGate;
        return {
          indexes: space.browse.indexes.map((known) => ({ ...known })),
          packages: space.browse.packages.map((known) => ({
            ...known,
            keywords: [...known.keywords],
          })),
          truncated: space.browse.truncated,
        } as T;
      }
      case "plugin_preview_index": {
        const asked = args as { index: string; name: string };
        space.sent.push(asked);
        if (previewGate) await previewGate;
        const entry = browseEntry(asked.index, asked.name);
        if (!entry) throw refuseCommand("not_found", "no such package in the index");
        return previewFor(entry, asked.index) as T;
      }
      case "plugin_install_index": {
        const asked = args as {
          index: string;
          name: string;
          expected_digest: string;
          expected_source: string;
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
        const installed = indexInstalledPackage(
          entry,
          preview.digest,
          space.indexInstallSource ?? preview.source,
        );
        // Installing a package under a name the Space holds replaces it.
        space.packages = [
          ...space.packages.filter((known) => known.name !== entry.name),
          installed,
        ];
        // The entry is one the Space holds now, so the next browse answer marks
        // it as installed.
        space.browse = {
          ...space.browse,
          packages: space.browse.packages.map((known) =>
            known.index === entry.index && known.name === entry.name
              ? { ...known, installed: true }
              : known,
          ),
        };
        // The Space recorded the install; the answer the client reads is lost.
        const lost = space.lostIndexInstalls.get(entry.name);
        if (lost !== undefined) {
          space.lostIndexInstalls.delete(entry.name);
          throw lost;
        }
        return {
          plugin: installed.plugin,
          name: installed.name,
          version: installed.version,
          digest: installed.digest,
          commit: installed.commit,
          source: installed.source,
          servers: [],
          skills: [],
          skipped: [],
          user: account.id,
        } as T;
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
        } as T;
      }
      case "plugin_enable":
      case "plugin_disable": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        const enabled = name === "plugin_enable";
        space.packages = space.packages.map((plugin) =>
          plugin.plugin === asked.plugin ? { ...plugin, enabled } : plugin,
        );
        return { plugin: asked.plugin, enabled, user: account.id } as T;
      }
      case "plugin_remove": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        const removed = space.packages.find((plugin) => plugin.plugin === asked.plugin);
        space.packages = space.packages.filter((plugin) => plugin.plugin !== asked.plugin);
        return { plugin: asked.plugin, name: removed?.name ?? "package", user: account.id } as T;
      }
      case "user_list":
        // Like the Space's answer, each row is its own copy, in join order.
        return space.users.map((known) => ({ ...known })) as T;
      case "space_settings":
        return {
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
        } as T;
      case "space_update": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin changes the Space's settings",
          );
        }
        const asked = args as { welcome_bot: boolean; standing_work_paused?: boolean };
        space.welcomeBot = asked.welcome_bot;
        space.standingWorkPaused = asked.standing_work_paused ?? false;
        emit("neha.space.updated", {
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
        });
        return {
          welcome_bot: space.welcomeBot,
          standing_work_paused: space.standingWorkPaused,
        } as T;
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
        return { ...asked, user: account.id } as T;
      }
      case "invitation_create":
      case "invitation_create_labeled": {
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only the Space Owner or an Admin invites a User");
        }
        space.invitationSeq += 1;
        // The unlabelled create carries no args; the labeled one names its label.
        const asked = (args ?? {}) as { label?: string | null };
        const invitation = invitationFor(space.invitationSeq, asked.label?.trim() ?? "");
        space.invitations = [invitation, ...space.invitations];
        return {
          user: space.account.id,
          invitation: { ...invitation },
          ...(space.redactInvitation ? {} : { secret: `secret${space.invitationSeq}` }),
        } as T;
      }
      case "invitation_list": {
        if (!space.account.is_admin) {
          throw refuseCommand("forbidden", "only the Space Owner or an Admin sees the invitations");
        }
        return space.invitations.map((known) => ({ ...known })) as T;
      }
      case "invitation_revoke": {
        if (!space.account.is_admin) {
          throw refuseCommand(
            "forbidden",
            "only the Space Owner or an Admin revokes an invitation",
          );
        }
        const asked = args as { invitation: string };
        if (!space.invitations.some((invitation) => invitation.id === asked.invitation)) {
          throw refuseCommand("not_found", "no such invitation");
        }
        space.invitationRevokes.push(asked.invitation);
        space.invitations = space.invitations.filter(
          (invitation) => invitation.id !== asked.invitation,
        );
        return {
          user: space.account.id,
          invitation: asked.invitation,
          revoked: true,
        } as T;
      }
      case "authenticator_start": {
        space.sent.push({});
        if (space.users.find((user) => user.id === account.id)?.authenticator) {
          throw refuseCommand("conflict", "an Authenticator is already on");
        }
        authenticatorAttempts = 0;
        return {
          uri: `otpauth://totp/Neha:${encodeURIComponent(account.display_name)}?secret=${TOTP_SECRET}&issuer=Neha&algorithm=SHA1&digits=6&period=30`,
          secret: TOTP_SECRET,
          algorithm: "SHA1",
          digits: 6,
          period: 30,
        } as T;
      }
      case "authenticator_confirm": {
        const asked = args as { code: string };
        space.sent.push(asked);
        if (asked.code !== TOTP_CODE) {
          authenticatorAttempts += 1;
          throw refuseCommand(
            authenticatorAttempts >= 5 ? "rate_limited" : "unauthorized",
            authenticatorAttempts >= 5 ? "too many wrong codes" : "invalid code",
          );
        }
        authenticatorAttempts = 0;
        space.users = space.users.map((user) =>
          user.id === account.id ? { ...user, authenticator: true } : user,
        );
        return { enabled: true } as T;
      }
      case "authenticator_remove": {
        const asked = args as { code: string };
        space.sent.push(asked);
        if (asked.code !== TOTP_CODE) {
          throw refuseCommand("unauthorized", "invalid code");
        }
        space.users = space.users.map((user) =>
          user.id === account.id ? { ...user, authenticator: false } : user,
        );
        return { enabled: false } as T;
      }
      case "authenticator_reset": {
        const asked = args as { user: string };
        space.sent.push(asked);
        if (!account.is_admin) throw refuseCommand("forbidden", "an Admin must reset it");
        if (!space.users.some((user) => user.id === asked.user)) {
          throw refuseCommand("not_found", "no such User");
        }
        space.users = space.users.map((user) =>
          user.id === asked.user ? { ...user, authenticator: false } : user,
        );
        return { user: asked.user, enabled: false } as T;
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
        } as T;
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
        } as T;
      }
      case "session_list":
        // Like the Space's answer, each row is its own copy, and only the
        // caller's own session reads current.
        return space.sessions.map((known) => ({
          ...known,
          current: known.id === space.sessionId,
        })) as T;
      case "session_revoke": {
        const asked = args as { session: string };
        if (!space.sessions.some((known) => known.id === asked.session)) {
          throw refuseCommand("not_found", "no such session");
        }
        space.sessions = space.sessions.filter((known) => known.id !== asked.session);
        return { user: space.account.id, session: asked.session, revoked: true } as T;
      }
      case "session_revoke_all": {
        const revoked = space.sessions.map((known) => known.id);
        space.sessions = [];
        return { user: space.account.id, revoked } as T;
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
        return { user: account.id, primary_bot: asked.bot } as T;
      }
      case "password_change": {
        const asked = args as { current: string; new: string };
        if (asked.current !== PASSWORD) {
          throw refuseCommand("invalid_argument", "the current password is not correct");
        }
        if (asked.new.trim().length < 8) {
          throw refuseCommand("invalid_argument", "the new password is too short");
        }
        // The password belongs to the account, so every session but the caller's
        // ends; signing in again with the new password is how they come back.
        const revoked = space.sessions
          .filter((known) => known.id !== space.sessionId)
          .map((known) => known.id);
        space.sessions = space.sessions.filter((known) => known.id === space.sessionId);
        return { user: space.account.id, changed: true, revoked } as T;
      }
      default: {
        // These commands exist in the wire contract but no browser scenario
        // needs yet. A newly generated command reaches this branch too, and
        // the assignment below fails to compile until the test either handles
        // it or names it explicitly here.
        type UnsupportedCommandName =
          | "group_threads_list"
          | "computer_add"
          | "conversation_list"
          | "mcp_sign_in_finish"
          | "plugin_install_pinned"
          | "plugin_preview"
          | "control_release"
          | "vault_set";
        const unsupported: UnsupportedCommandName = name;
        throw new Error(`the fake Space cannot answer ${unsupported}`);
      }
    }
  }
}
