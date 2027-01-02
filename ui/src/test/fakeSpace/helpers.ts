// Derived helpers over the fake Space's state: naming Bots and Computers,
// projecting a Chat, guarding Group/Board/Task permissions, and building the
// package install fixtures. Command modules receive these bound to `space`.
import type {
  Approval,
  ApprovalAudienceView,
  AttentionItem,
  BoardView,
  Bot,
  BotListEntry,
  Chat,
  ChatListEntry,
  Computer,
  EventKind,
  Group,
  GroupApproval,
  GroupRole,
  IndexEntryView,
  InstalledPlugin,
  McpServer,
  Message,
  Model,
  ModelView,
  NotificationScope,
  PageView,
  PluginView,
  Provider,
  ProviderView,
  QuestionView,
  Skill,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { compareBotIds } from "@/shared/lib/domain";
import { botUsageOf, indexPreview } from "./fixtures";
import type { FakeHarness } from "./harness";
import { refuseCommand } from "./protocol";
import type { FakeSpace } from "./state";

export type Emit = (kind: EventKind, data: Record<string, unknown>, at?: string) => void;

// The page `plugin_detail` answers with for one installed package. The package
// list carries the facts the list needs; the page adds what the package
// declares and what the install reported.
export function packageView(space: FakeSpace, plugin: InstalledPlugin): PluginView {
  const setup = space.packageSetups[plugin.name];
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
    ...(setup === undefined ? {} : { setup }),
    skipped: space.packageSkips[plugin.name] ?? [],
  };
}

// The index entry a browse answer offers, by the base URL of the index that
// offered it and the name it gave the package.
export function browseEntry(
  space: FakeSpace,
  index: string,
  name: string,
): IndexEntryView | undefined {
  return space.browse.packages.find(
    (known) => space.browse.indexes[known.index]?.url === index && known.name === name,
  );
}

// The page `plugin_preview_index` answers with for one entry, unless a test
// named its own page for it. Its source names the index the entry came from,
// the address the install would record.
export function previewFor(space: FakeSpace, entry: IndexEntryView, index: string): PluginView {
  return (
    space.indexPreviews[`${index} ${entry.name}`] ??
    indexPreview(entry, { source: `${index}/${entry.name}` })
  );
}

export function nextSkillId(space: FakeSpace): string {
  const taken = new Set(space.skills.map((skill) => skill.id));
  let index = 1;
  while (taken.has(`k${index}`)) index += 1;
  return `k${index}`;
}

type DeclaredServer = PluginView["servers"][number] & {
  args?: string[];
  cwd?: string | null;
  data_cwd?: boolean;
  env?: Record<string, string>;
};

export function sameStrings(
  left: readonly string[] | undefined,
  right: readonly string[] | undefined,
) {
  const a = left ?? [];
  const b = right ?? [];
  return a.length === b.length && a.every((value, index) => value === b[index]);
}

export function sameEnvironment(
  left: Record<string, string> | undefined,
  right: Record<string, string> | undefined,
) {
  const a = left ?? {};
  const b = right ?? {};
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => a[key] === b[key]);
}

export function sameHeaders(left: Record<string, string>, right: Record<string, string>) {
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every((key) => left[key] === right[key]);
}

export function sameServerIdentity(existing: McpServer, declared: DeclaredServer): boolean {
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
export function installPreview(
  space: FakeSpace,
  entry: IndexEntryView,
  preview: PluginView,
  source: string,
  origin: string,
): InstalledPlugin {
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
    const server = existing?.server ?? nextServerId(space);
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
      by: existing?.by ?? space.account.id,
      by_name: existing?.by_name ?? space.account.display_name,
      plugin,
      connected: state.connected,
      // Context7 is public: a connected public server stores no credential.
      credential:
        existing?.credential ?? (state.connected && entry.name !== "context7" ? "user" : "none"),
      ...(state.connected ? {} : { reason: state.reason ?? ("auth_required" as const) }),
    };
  });
  const skillRows: Skill[] = preview.skills.map((declared) => {
    const old = sameSource
      ? previous.skills.find((known) => known.name === declared.name)
      : undefined;
    const existing = old ? space.skills.find((known) => known.id === old.skill) : undefined;
    const id = existing?.id ?? nextSkillId(space);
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
  const installed: InstalledPlugin = {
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

// The Bot that owns a Chat, like the Space answers bot_show.
export function botFor(space: FakeSpace, botRegistry: Record<string, Bot>, id: string): Bot {
  const created = botRegistry[id];
  if (created) return created;
  if (id === space.otherBot.id) return space.otherBot;
  if (id === space.thirdBot.id) return space.thirdBot;
  if (id === space.sharedBot.id) return space.sharedBot;
  return space.bot;
}

// The Computer a Bot works on, like the Space answers bot_show.
export function computerFor(space: FakeSpace, id: string): Computer {
  return space.computers.find((known) => known.id === id) ?? space.computer;
}

// Who may use a Bot besides its owner, exactly as the Space decides it.
export function canUseBot(space: FakeSpace, known: Bot): boolean {
  if (known.owner === space.account.id) return true;
  if (known.access.kind === "everyone") return true;
  if (known.access.kind === "named") return known.access.users.includes(space.account.id);
  return false;
}

// The Bots this account owns, in the same set bot_list reads.
export function ownedBots(space: FakeSpace, botRegistry: Record<string, Bot>): Bot[] {
  const known = [
    ...space.chats.map((chat) => botFor(space, botRegistry, chat.bot)),
    ...space.extraBots,
  ].filter((bot) => bot.owner === space.account.id);
  return [...new Map(known.map((bot) => [bot.id, bot])).values()];
}

// The Space resolves the pointer only while it names an owned Bot; otherwise
// the first owned Bot in the client's identifier order is Primary.
export function primaryBotId(space: FakeSpace, botRegistry: Record<string, Bot>): string | null {
  const owned = ownedBots(space, botRegistry);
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
export function botView(known: Bot): BotListEntry {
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
export function derivedWorkspaceDir(name: string): string {
  const stem = name
    .trim()
    .replace(/[^\p{L}\p{N}_-]+/gu, "-")
    .replace(/^[-.]+|[-.]+$/g, "");
  return stem === "" ? "bot" : stem;
}

export function viewerBot(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  known: Bot,
): BotListEntry {
  const own = space.chats.find(
    (entry) => entry.bot === known.id && entry.owner === space.account.id,
  );
  const owned = known.owner === space.account.id;
  const ownerMemories =
    known.owner_memory_count ??
    (space.memories[known.id] ?? []).filter((entry) => entry.scope === "owner").length;
  const model = space.models.find((entry) => entry.id === known.model);
  const provider = model ? space.providers.find((entry) => entry.id === model.provider) : undefined;
  const usesPersonalModel =
    known.uses_personal_model ??
    (model !== undefined && (model.scope ?? provider?.scope ?? "space") === "personal");
  const botCredentials = (known.mcp_bot_credentials ?? []).filter((server) =>
    (known.mcps ?? []).includes(server),
  );
  return {
    ...botView(known),
    ...(botCredentials.length > 0 ? { mcp_bot_credentials: botCredentials } : {}),
    // The owner reads how many owner memories the Bot saved and whether it uses
    // a Personal Model; another reader learns neither.
    ...(owned
      ? {
          owner_memory_count: ownerMemories,
          uses_personal_model: usesPersonalModel,
        }
      : {}),
    // A Bot's owner sees the folder it locks; anyone else reads no path.
    ...(owned ? {} : { working_dir: undefined }),
    // A Bot's owner sees its access; anyone else reads the mask BotList applies.
    ...(owned ? {} : { grants: [], full_access: false }),
    viewer_chat: owned ? known.chat : (own?.id ?? null),
    primary: owned && known.id === primaryBotId(space, botRegistry),
  };
}

// Provider setup gives a User without a conversation the same initial Neha Bot
// the Space creates. The events let the browser exercise its first-open path.
export function ensureInitialBot(
  space: FakeSpace,
  harness: Pick<FakeHarness, "botRegistry" | "botCounts">,
  emit: Emit,
) {
  if (
    space.primaryBotInitialized ||
    primaryBotId(space, harness.botRegistry) !== null ||
    !space.models.some((model) => model.is_default)
  ) {
    return;
  }
  harness.botCounts.initial += 1;
  const id = `b-initial-${harness.botCounts.initial}`;
  const chatId = `h-initial-${harness.botCounts.initial}`;
  const created: Bot = {
    id,
    owner: space.account.id,
    name: "Neha",
    computer: space.hostedComputer.id,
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
  harness.botRegistry[id] = created;
  space.primaryBotInitialized = true;
  space.chats = [
    ...space.chats,
    { id: chatId, owner: space.account.id, bot: id } as unknown as Chat,
  ];
  space.primaryBot = id;
  emit("neha.bot.created", {
    bot: id,
    owner: space.account.id,
    name: created.name,
    computer: created.computer,
    chat: chatId,
    picture: null,
  });
  emit("neha.chat.created", { chat: chatId, owner: space.account.id, bot: id });
  emit("neha.user.primary_bot_set", { user: space.account.id, bot: id });
}

// One Chat as the Space projects it: its own state, and the Run it follows.
export function project(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  known: Chat,
): ChatListEntry {
  const status = space.statuses[known.id];
  const active = space.activeRuns[known.id];
  const plan = active == null ? undefined : space.runs[active]?.plan;
  const waiting = active == null ? undefined : space.waiting[active];
  const bot = botFor(space, botRegistry, known.bot);
  const messages = known.id === space.chat.id ? space.messages : space.otherMessages;
  const latest = messages.at(-1);
  return {
    ...known,
    bot_name: bot.name,
    bot_picture: bot.picture ?? null,
    bot_usable: canUseBot(space, bot),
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

export function providerEntry(known: Provider): ProviderView {
  return { ...known, scope: known.scope ?? "space", enabled: known.enabled ?? true };
}

export function modelEntry(known: Model): ModelView {
  return { ...known, scope: known.scope ?? "space" };
}

// Keeps the Thread list answer in step with a Message the fake Space accepted.
// Tests that need a particular projection still set `space.groupThreads`
// directly; ordinary sends exercise the same root/reply bookkeeping as a Space.
export function recordGroupThread(space: FakeSpace, group: { id: string }, message: Message): void {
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

export function readsGroup(space: FakeSpace, group: Group): boolean {
  return (
    group.everyone !== undefined ||
    group.members.some(
      (member) => member.member.kind === "user" && member.member.id === space.account.id,
    )
  );
}

// One Board's role for the caller, using the same Read/Post/Manage order the
// Space's Grants use. The Board Owner holds Manage implicitly.
export function boardRole(space: FakeSpace, board: BoardView): GroupRole | null {
  if (board.owner === space.account.id) return "manage";
  const member = board.members.find(
    (known) => known.member.kind === "user" && known.member.id === space.account.id,
  );
  return member?.role ?? board.everyone ?? null;
}

export function boardFor(space: FakeSpace, id: string): BoardView | undefined {
  return space.boards.find((known) => known.board === id);
}

export function groupRole(space: FakeSpace, group: Group): GroupRole | null {
  if (group.owner === space.account.id) return "manage";
  const member = group.members.find(
    (known) => known.member.kind === "user" && known.member.id === space.account.id,
  );
  return member?.role ?? group.everyone ?? null;
}

export function roleInContainer(
  space: FakeSpace,
  conversation: string,
  userId: string,
): GroupRole | null {
  const group = space.groups.find((known) => known.id === conversation);
  if (group) {
    if (group.owner === userId) return "manage";
    const member = group.members.find(
      (known) => known.member.kind === "user" && known.member.id === userId,
    );
    return member?.role ?? group.everyone ?? null;
  }
  const board = space.boards.find((known) => known.board === conversation);
  if (board) {
    if (board.owner === userId) return "manage";
    const member = board.members.find(
      (known) => known.member.kind === "user" && known.member.id === userId,
    );
    return member?.role ?? board.everyone ?? null;
  }
  return null;
}

export function readsContainer(space: FakeSpace, conversation: string, userId: string): boolean {
  const group = space.groups.find((known) => known.id === conversation);
  if (group) {
    return (
      group.everyone !== undefined ||
      group.members.some((known) => known.member.kind === "user" && known.member.id === userId)
    );
  }
  const board = space.boards.find((known) => known.board === conversation);
  if (board) {
    return (
      board.owner === userId ||
      board.everyone !== undefined ||
      board.members.some((known) => known.member.kind === "user" && known.member.id === userId)
    );
  }
  return space.chats.some((known) => known.id === conversation && known.owner === userId);
}

export function botInContainer(space: FakeSpace, conversation: string, botId: string): boolean {
  const group = space.groups.find((known) => known.id === conversation);
  if (group) {
    const member = group.members.find(
      (known) => known.member.kind === "bot" && known.member.id === botId,
    );
    return member !== undefined && member.role !== "read";
  }
  const board = space.boards.find((known) => known.board === conversation);
  if (board) {
    const member = board.members.find(
      (known) => known.member.kind === "bot" && known.member.id === botId,
    );
    return member !== undefined && member.role !== "read";
  }
  return false;
}

export function containerArchived(space: FakeSpace, conversation: string): boolean {
  const group = space.groups.find((known) => known.id === conversation);
  if (group) return group.archived === true;
  const board = space.boards.find((known) => known.board === conversation);
  return board?.archived === true;
}

export function localComputerOwner(space: FakeSpace, id: string | undefined): string | null {
  if (!id) return null;
  const known = space.computers.find((computer) => computer.id === id);
  return known?.kind === "local" ? known.owner : null;
}

export interface FakeWaitAudience {
  can_answer: boolean;
  direct: boolean;
  waiting_on: string;
  owner_only: boolean;
}

// The fake Space's approximation of the server's Approval authority for the
// current viewer. It follows the same Local-owner, management, ordinary
// Post/Bot, and orphan-escalation rules as the real record.
export function fakeApprovalAudience(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  card: Approval | (ApprovalAudienceView & { expired?: boolean }),
  viewerId: string,
): FakeWaitAudience {
  const audienceCard = "conversation" in card;
  const conversation = audienceCard ? card.conversation : card.chat;
  const bot = card.bot;
  const reason = "reason" in card ? card.reason : undefined;
  const threaded =
    space.groups.some((known) => known.id === conversation) ||
    space.boards.some((known) => known.board === conversation);
  const localIds = [
    "computer" in card ? card.computer : undefined,
    "tool" in card && card.tool === "transfer_file"
      ? (card as { transfer_from?: string | null }).transfer_from
      : undefined,
  ].filter((id): id is string => typeof id === "string" && id !== "");
  const localOwners = localIds
    .map((id) => localComputerOwner(space, id))
    .filter((owner): owner is string => owner !== null);
  if (audienceCard) {
    const stored = card as ApprovalAudienceView & {
      direct?: boolean;
      owner_only?: boolean;
    };
    const can_answer = stored.can_answer === true;
    const waiting_on = stored.waiting_on || viewerId;
    const direct =
      typeof stored.direct === "boolean" ? stored.direct : can_answer && waiting_on === viewerId;
    return {
      can_answer,
      direct,
      waiting_on,
      owner_only: stored.owner_only ?? localOwners.length > 0,
    };
  }
  const acting = card.acting ?? viewerId;
  const botOwner = botFor(space, botRegistry, bot).owner;
  const role = threaded ? roleInContainer(space, conversation, viewerId) : null;
  const memberPost =
    role !== null &&
    (role === "post" || role === "manage") &&
    !containerArchived(space, conversation);
  const botGranted = botInContainer(space, conversation, bot);
  const ownerOnly = localOwners.length > 0;
  if (ownerOnly) {
    const owner = localOwners[0]!;
    const can = owner === viewerId;
    return {
      can_answer: can,
      direct: can,
      waiting_on: owner,
      owner_only: true,
    };
  }
  if (!threaded) {
    const can = viewerId === acting;
    return {
      can_answer: can,
      direct: can,
      waiting_on: acting,
      owner_only: false,
    };
  }
  const reads = readsContainer(space, conversation, viewerId);
  if (reason === "space_management") {
    const actingAuthorized =
      space.users.some((user) => user.id === acting) && readsContainer(space, conversation, acting);
    const can = reads && (viewerId === acting || viewerId === botOwner);
    const direct = can && ((viewerId === acting && actingAuthorized) || viewerId === botOwner);
    const waiting_on = actingAuthorized ? acting : (botOwner ?? acting);
    return { can_answer: can, direct, waiting_on, owner_only: false };
  }
  const can = reads && memberPost && botGranted;
  const actingRole = roleInContainer(space, conversation, acting);
  const actingCan =
    actingRole !== null &&
    (actingRole === "post" || actingRole === "manage") &&
    !containerArchived(space, conversation) &&
    readsContainer(space, conversation, acting) &&
    botInContainer(space, conversation, bot);
  const direct = can && (viewerId === acting || !actingCan);
  return { can_answer: can, direct, waiting_on: acting, owner_only: false };
}

export function fakeQuestionAudience(
  space: FakeSpace,
  question: QuestionView,
  viewerId: string,
): { can_answer: boolean; direct: boolean; waiting_on: string } {
  const threaded =
    space.groups.some((known) => known.id === question.chat) ||
    space.boards.some((known) => known.board === question.chat);
  let can_answer: boolean;
  let direct: boolean;
  if (!threaded) {
    can_answer = question.acting === viewerId;
    direct = can_answer;
  } else {
    const role = roleInContainer(space, question.chat, viewerId);
    const memberPost =
      role !== null &&
      (role === "post" || role === "manage") &&
      !containerArchived(space, question.chat);
    can_answer =
      readsContainer(space, question.chat, viewerId) &&
      memberPost &&
      botInContainer(space, question.chat, question.bot);
    const actingRole = roleInContainer(space, question.chat, question.acting);
    const actingCan =
      actingRole !== null &&
      (actingRole === "post" || actingRole === "manage") &&
      !containerArchived(space, question.chat) &&
      readsContainer(space, question.chat, question.acting) &&
      botInContainer(space, question.chat, question.bot);
    direct = can_answer && (viewerId === question.acting || !actingCan);
  }
  if (typeof question.can_answer === "boolean") can_answer = question.can_answer;
  if (typeof question.direct === "boolean") direct = question.direct && can_answer;
  return { can_answer, direct, waiting_on: question.acting };
}

// The L1 attention items the fake Space answers for one viewer. The real
// server owns this projection; keeping one helper here keeps attention_list,
// question_list, approval_list, and digest counts aligned.
export function fakeAttentionItems(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  viewerId: string,
): AttentionItem[] {
  const at = "2026-01-01T00:00:00.000Z";
  const kindOf = (id: string): "group" | "board" | "chat" => {
    if (space.groups.some((group) => group.id === id)) return "group";
    if (space.boards.some((board) => board.board === id)) return "board";
    return "chat";
  };
  const items: AttentionItem[] = [];
  for (const question of space.questions) {
    if (question.decision || question.expired || question.closed === true) continue;
    const audience = fakeQuestionAudience(space, question, viewerId);
    if (!audience.direct || !audience.can_answer) continue;
    items.push({
      kind: "question",
      conversation: question.chat,
      conversation_kind: kindOf(question.chat),
      bot: question.bot,
      run: question.run,
      id: question.question,
      created_at: at,
      waiting_on: audience.waiting_on,
      summary: question.input.text,
      question: {
        ...question,
        direct: true,
        can_answer: true,
        waiting_on: audience.waiting_on,
      } as AttentionItem["question"],
    });
  }
  for (const approval of space.approvals) {
    if (approval.decided != null || approval.expired === true) continue;
    const audience = fakeApprovalAudience(space, botRegistry, approval, viewerId);
    if (!audience.direct || !audience.can_answer) continue;
    items.push({
      kind: "approval",
      conversation: approval.chat,
      conversation_kind: kindOf(approval.chat),
      bot: approval.bot,
      run: approval.run,
      id: approval.approval,
      created_at: at,
      waiting_on: audience.waiting_on,
      summary: approval.summary,
      approval: { ...approval },
    });
  }
  for (const card of space.groupApprovals) {
    if (card.decided != null || card.expired === true) continue;
    const conversation = "conversation" in card ? card.conversation : card.chat;
    if (kindOf(conversation) === "chat") continue;
    const audience = fakeApprovalAudience(space, botRegistry, card, viewerId);
    if (!audience.direct || !audience.can_answer) continue;
    const approval =
      "conversation" in card
        ? {
            ...card,
            waiting_on: audience.waiting_on,
            can_answer: true,
            direct: true,
            ...(audience.owner_only ? { owner_only: true } : {}),
          }
        : { ...card };
    items.push({
      kind: "approval",
      conversation,
      conversation_kind: kindOf(conversation),
      bot: card.bot,
      run: "run" in card ? (card.run ?? card.approval) : card.approval,
      id: card.approval,
      created_at: at,
      waiting_on: audience.waiting_on,
      summary: card.summary ?? "",
      approval,
    });
  }
  for (const request of space.vaultRequests) {
    if (request.saved || request.declined || request.expired === true) continue;
    if ("acting" in request && typeof request.acting === "string" && request.acting !== viewerId) {
      continue;
    }
    items.push({
      kind: "credential",
      conversation: request.chat,
      conversation_kind: kindOf(request.chat),
      bot: request.bot,
      run: request.run,
      id: request.request,
      created_at: at,
      waiting_on: viewerId,
      summary: request.label,
      request: { ...request },
    });
  }
  for (const [run, wait] of Object.entries(space.waiting)) {
    if (!wait || wait.reason !== "control_request" || wait.answer === "not_now") continue;
    const chat = space.chats.find((known) => space.activeRuns[known.id] === run);
    const boardTask = space.tasks.find(
      (known) =>
        known.active_run === run && space.boards.some((board) => board.board === known.group),
    );
    if (!chat && !boardTask) continue;
    items.push({
      kind: "control_request",
      conversation: chat?.id ?? boardTask!.group,
      conversation_kind: chat ? "chat" : "board",
      bot: chat?.bot ?? boardTask!.claimed_by ?? boardTask!.assignee ?? "b2",
      run,
      id: wait.request ?? run,
      created_at: at,
      waiting_on: viewerId,
      summary: wait.text ?? "Take control of the screen",
      wait: { ...wait },
    });
  }
  return items;
}

export function fakeApprovalList(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  viewerId: string,
  chat?: string,
): GroupApproval[] {
  const chatCards = space.approvals
    .filter((approval) => chat === undefined || approval.chat === chat)
    .map((approval) => ({ ...approval }));
  const groupCards: GroupApproval[] = [];
  for (const card of space.groupApprovals) {
    const conversation = "conversation" in card ? card.conversation : card.chat;
    if (chat !== undefined && conversation !== chat) continue;
    const audience = fakeApprovalAudience(space, botRegistry, card, viewerId);
    if (audience.direct && audience.can_answer) {
      groupCards.push({ ...card } as GroupApproval);
      continue;
    }
    if ("conversation" in card) {
      groupCards.push({
        ...card,
        waiting_on: audience.waiting_on,
        can_answer: audience.can_answer,
        direct: audience.direct,
        ...(audience.owner_only ? { owner_only: true } : {}),
      } as GroupApproval);
      continue;
    }
    groupCards.push({
      approval: card.approval,
      conversation: card.chat,
      ...(card.thread ? { thread: card.thread } : {}),
      bot: card.bot,
      ...(card.computer ? { computer: card.computer } : {}),
      ...(card.action ? { action: card.action } : {}),
      tool: card.tool,
      ...(card.arguments ? { arguments: card.arguments } : {}),
      summary: card.summary,
      cautions: card.cautions ?? [],
      waiting_on: audience.waiting_on,
      decided: card.decided ?? null,
      ...(card.expires_at ? { expires_at: card.expires_at } : {}),
      ...(card.expired ? { expired: true } : {}),
      can_answer: audience.can_answer,
      direct: audience.direct,
      ...(audience.owner_only ? { owner_only: true } : {}),
      ...(card.reason ? { reason: card.reason } : {}),
    } as GroupApproval);
  }
  return [...chatCards, ...groupCards];
}

// How many requests wait for the caller in the fake Space. By default it
// follows the muted pending rules `attention_list` applies; the digest
// snapshot counts muted waits too, as the real Space does.
export function fakeWaitingCount(
  space: FakeSpace,
  botRegistry: Record<string, Bot>,
  options: { includeMuted?: boolean } = {},
): number {
  const includeMuted = options.includeMuted === true;
  const muted = (scope: NotificationScope) =>
    !includeMuted &&
    space.storedNotificationMutes.some(
      (mute) => mute.muted && sameNotificationScope(mute.scope, scope),
    );
  if (muted({ kind: "space" })) return 0;
  const items = fakeAttentionItems(space, botRegistry, space.account.id).filter((item) => {
    if (item.conversation_kind === "group" && muted({ kind: "group", group: item.conversation })) {
      return false;
    }
    if (item.conversation_kind === "board" && muted({ kind: "board", board: item.conversation })) {
      return false;
    }
    return !muted({ kind: "bot", bot: item.bot });
  });
  const summons = space.attentionSummons.filter((item) => {
    if (item.conversation_kind === "group" && muted({ kind: "group", group: item.conversation })) {
      return false;
    }
    if (item.conversation_kind === "board" && muted({ kind: "board", board: item.conversation })) {
      return false;
    }
    return !muted({ kind: "bot", bot: item.bot });
  });
  const taskRequests = space.attentionTaskRequests.filter((item) => {
    if (item.conversation_kind === "group" && muted({ kind: "group", group: item.board })) {
      return false;
    }
    if (item.conversation_kind === "board" && muted({ kind: "board", board: item.board })) {
      return false;
    }
    return item.bot == null || !muted({ kind: "bot", bot: item.bot });
  });
  return items.length + summons.length + taskRequests.length;
}

export function requireGroupPost(space: FakeSpace, group: Group): void {
  if (!readsGroup(space, group)) throw refuseCommand("not_found", "no such Group");
  if (group.archived === true) throw refuseCommand("conflict", "the Group is archived");
  const role = groupRole(space, group);
  if (role !== "post" && role !== "manage") {
    throw refuseCommand("forbidden", "the User cannot post in the Group");
  }
}

export function requireTask(space: FakeSpace, task: TaskView): TaskView {
  const group = space.groups.find((known) => known.id === task.group);
  if (group) {
    if (!readsGroup(space, group)) throw refuseCommand("not_found", "no such Task");
    return task;
  }
  const board = boardFor(space, task.group);
  if (!board || boardRole(space, board) === null) throw refuseCommand("not_found", "no such Task");
  return task;
}

export function requireTaskManager(space: FakeSpace, task: TaskView): void {
  requireTask(space, task);
  const group = space.groups.find((known) => known.id === task.group);
  const role = group ? groupRole(space, group) : boardRole(space, boardFor(space, task.group)!);
  if (!group && role !== "post" && role !== "manage") {
    throw refuseCommand("forbidden", "the User cannot post in the Board");
  }
  if (task.owner !== space.account.id && role !== "manage") {
    throw refuseCommand("forbidden", "only the Task owner or a Group manager changes it");
  }
}

export function nextTaskId(space: FakeSpace): string {
  let index = space.tasks.length + 1;
  while (space.tasks.some((task) => task.task === `t${index}`)) index += 1;
  return `t${index}`;
}

export function nextBoardId(space: FakeSpace): string {
  let index = space.boards.length + 1;
  while (space.boards.some((board) => board.board === `board${index}`)) index += 1;
  return `board${index}`;
}

export function addTaskMessage(
  space: FakeSpace,
  emit: Emit,
  group: { id: string },
  text: string,
  replyTo?: string,
): Message {
  const message: Message = {
    id: `gm${space.groupMessages.length + 1}`,
    chat: group.id,
    author: { kind: "user", id: space.account.id },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: String(space.seq + 1),
    run: null,
    file: null,
    ...(replyTo ? { reply_to: replyTo, thread_id: replyTo } : {}),
  };
  space.groupMessages.push(message);
  recordGroupThread(space, group, message);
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

export function taskState(space: FakeSpace, task: TaskView): TaskView["state"] {
  if (task.state !== "waiting" && task.state !== "ready") return task.state;
  return task.needs.every((need) =>
    space.tasks.some((known) => known.task === need && known.state === "completed"),
  )
    ? "ready"
    : "waiting";
}

// A copy of one Page, so a caller cannot change the fake Space's own state
// through the answer it renders.
export function copyPage(view: PageView): PageView {
  return {
    ...view,
    access:
      view.access.kind === "people"
        ? { kind: "people", users: [...view.access.users] }
        : { ...view.access },
  };
}

export function sameNotificationScope(left: NotificationScope, right: NotificationScope): boolean {
  if (left.kind !== right.kind) return false;
  if (left.kind === "bot" && right.kind === "bot") return left.bot === right.bot;
  if (left.kind === "group" && right.kind === "group") return left.group === right.group;
  if (left.kind === "board" && right.kind === "board") return left.board === right.board;
  return true;
}

// What a started sign-in's next poll answers. The newest flow's state is the
// test's `signInState` knob; an older flow keeps what the Space recorded when a
// newer start replaced it.
export function signInStateOf(space: FakeSpace, id: string): "pending" | "finished" | "failed" {
  if (space.signIns.at(-1)?.id === id) return space.signInState;
  return space.signInStates[id] ?? "pending";
}

// The identifier the fake Space gives the next server it records: the first
// free `s<n>`, so a fixture server cannot make two rows share an id.
export function nextServerId(space: FakeSpace): string {
  const taken = new Set(space.servers.map((server) => server.server));
  let index = 1;
  while (taken.has(`s${index}`)) index += 1;
  return `s${index}`;
}
