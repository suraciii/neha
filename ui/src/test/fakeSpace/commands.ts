// The fake Space's command transport: one class answers every command by
// name, delegating each domain slice to its own module.

import { createSignal } from "solid-js";
import { isNewerVersion } from "@/pages/library/model/version";
import type {
  ActionStatus,
  Bot,
  Chat,
  CommandArgs,
  CommandCallTuple,
  CommandName,
  CommandOptions,
  CommandResultMap,
  InFlightMode,
  MemoryKind,
  MemoryList,
  Message,
  NotificationScope,
  OutgoingDraftValues,
  PageLibraryView,
  PageSummary,
  RunStatus,
  RunWait,
  SubscriptionHandlers,
  UrlPreviewRequest,
  WindowPreviewView,
} from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import {
  automationHistory,
  automationList,
  automationRemove,
  automationRun,
  automationUpdate,
} from "./automations";
import { boardTaskCommand } from "./boards";
import { botsCommand } from "./bots";
import { botTemplatesCommand } from "./botTemplates";
import { computersCommand } from "./computers";
import type { FakeContext } from "./context";
import { botUsageOf, indexEntry, indexPreview } from "./fixtures";
import { groupAdminCommand, groupCommand } from "./groups";
import type { StopEndEvent } from "./harness";
import {
  addTaskMessage,
  boardFor,
  boardRole,
  botFor,
  botView,
  browseEntry,
  canUseBot,
  computerFor,
  copyPage,
  derivedWorkspaceDir,
  type Emit,
  ensureInitialBot,
  fakeApprovalList,
  fakeAttentionItems,
  fakeQuestionAudience,
  fakeWaitingCount,
  groupRole,
  installPreview,
  modelEntry,
  nextBoardId,
  nextServerId,
  nextSkillId,
  nextTaskId,
  ownedBots,
  packageView,
  previewFor,
  primaryBotId,
  project,
  providerEntry,
  readsGroup,
  recordGroupThread,
  requireGroupPost,
  requireTask,
  requireTaskManager,
  sameHeaders,
  sameNotificationScope,
  signInStateOf,
  taskState,
  viewerBot,
} from "./helpers";
import { serveFiles } from "./http";
import { mcpCommand } from "./mcp";
import { messagesCommand } from "./messages";
import { pagesCommand } from "./pages";
import { pluginsCommand } from "./plugins";
import { preferencesCommand } from "./preferences";
import { checkCommandShape, refuseCommand } from "./protocol";
import { providerCommand } from "./providers";
import { rulesCommand } from "./rules";
import { runsCommand } from "./runs";
import {
  createFakeSpaceRuntime,
  defaultRuntime,
  type FakeSpace,
  type FakeSpaceRuntime,
  runtimeForSpace,
} from "./state";
import { workspaceCommand } from "./workspace";

function contextFor(commands: FakeCommands, runtime: FakeSpaceRuntime): FakeContext {
  const { space, harness, emit, vault } = runtime;
  const { gates, botRegistry, botCounts } = harness;
  return {
    space,
    account: space.account,
    emit,
    vault,
    gates,
    botRegistry,
    botCounts,
    refuseCommand,
    command: (name, args) =>
      (commands.command as unknown as (name: CommandName, args?: unknown) => Promise<unknown>)(
        name as CommandName,
        args,
      ),
    onComputerChanged: (computer) => {
      queueMicrotask(() => commands.onComputerChanged?.(computer));
    },
    botFor: (id) => botFor(space, botRegistry, id),
    computerFor: (id) => computerFor(space, id),
    canUseBot: (known) => canUseBot(space, known),
    ownedBots: () => ownedBots(space, botRegistry),
    primaryBotId: () => primaryBotId(space, botRegistry),
    botView,
    derivedWorkspaceDir,
    viewerBot: (known) => viewerBot(space, botRegistry, known),
    ensureInitialBot: () => ensureInitialBot(space, harness, emit),
    project: (known) => project(space, botRegistry, known),
    providerEntry,
    modelEntry,
    recordGroupThread: (group, message) => recordGroupThread(space, group, message),
    readsGroup: (group) => readsGroup(space, group),
    boardRole: (board) => boardRole(space, board),
    boardFor: (id) => boardFor(space, id),
    groupRole: (group) => groupRole(space, group),
    fakeAttentionItems: (viewerId) => fakeAttentionItems(space, botRegistry, viewerId),
    fakeWaitingCount: (options) => fakeWaitingCount(space, botRegistry, options),
    requireGroupPost: (group) => requireGroupPost(space, group),
    requireTask: (task) => requireTask(space, task),
    requireTaskManager: (task) => requireTaskManager(space, task),
    nextTaskId: () => nextTaskId(space),
    nextBoardId: () => nextBoardId(space),
    addTaskMessage: (group, text, replyTo) => addTaskMessage(space, emit, group, text, replyTo),
    taskState: (task) => taskState(space, task),
    copyPage,
    sameNotificationScope,
    packageView: (plugin) => packageView(space, plugin),
    browseEntry: (index, name) => browseEntry(space, index, name),
    previewFor: (entry, index) => previewFor(space, entry, index),
    nextSkillId: () => nextSkillId(space),
    nextServerId: () => nextServerId(space),
    installPreview: (entry, preview, source, origin) =>
      installPreview(space, entry, preview, source, origin),
    signInStateOf: (id) => signInStateOf(space, id),
  };
}

export class FakeCommands {
  private readonly connectionListeners = new Set<(connected: boolean) => void>();
  onOutdated: ((release: string | null) => void) | null = null;
  onComputerChanged: ((computer: string) => void) | null = null;
  onBackgroundProcessesChanged: ((computer: string) => void) | null = null;
  onWindowPreviewsChanged: ((run: string, previews: WindowPreviewView[]) => void) | null = null;
  onReadStateChanged:
    | ((change: {
        conversation: string;
        thread?: string;
        read_seq: string;
        manual_unread: boolean;
      }) => void)
    | null = null;
  static get current(): FakeCommands | null {
    return defaultRuntime.harness.currentCommands.current as FakeCommands | null;
  }

  static set current(value: FakeCommands | null) {
    defaultRuntime.harness.currentCommands.current = value;
  }
  private readonly runtime: FakeSpaceRuntime;
  // The fake holds the same connection state contract as the real transport:
  // false until the session greets, true afterwards, and callbacks fire only on
  // a change. A reactive signal mirrors `Commands.connectionState()` so views
  // that hide banners while disconnected update after subscribe/close.
  private connected = false;
  private readonly connection = createSignal(false, { ownedWrite: true });

  constructor(target?: FakeSpace | FakeSpaceRuntime, options?: { trackCurrent?: boolean }) {
    this.runtime =
      target === undefined
        ? defaultRuntime
        : "harness" in target
          ? target
          : runtimeForSpace(target);
    if (options?.trackCurrent !== false) {
      this.runtime.harness.currentCommands.current = this;
    }
  }

  isConnected(): boolean {
    return this.connected;
  }

  connectionState(): boolean {
    return this.connection[0]();
  }

  addConnectionListener(listener: (connected: boolean) => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  private setConnected(connected: boolean): void {
    if (this.connected === connected) return;
    this.connected = connected;
    this.connection[1](connected);
    for (const listener of [...this.connectionListeners]) {
      if (!this.connectionListeners.has(listener)) continue;
      listener(connected);
    }
  }

  supportsAutomations(): boolean {
    return this.runtime.space.automationSupported;
  }

  supportsChatSuggestions(): boolean {
    return this.runtime.space.outdatedRelease === null;
  }

  supportsChatNextPrompt(): boolean {
    return this.runtime.space.outdatedRelease === null;
  }

  supportsMessageFiles(): boolean {
    return this.runtime.space.messageFilesSupported;
  }

  supportsFeatureFlags(): boolean {
    return this.runtime.space.featureFlagsSupported;
  }

  supportsLabs(): boolean {
    return this.runtime.space.labsSupported;
  }

  supportsOutgoingDraftEdits(): boolean {
    return this.runtime.space.outgoingDraftEditsSupported;
  }

  supportsReadState(): boolean {
    return this.runtime.space.readStateSupported;
  }

  supportsWindowPreviews(): boolean {
    return true;
  }

  supportsDeferredWakes(): boolean {
    return true;
  }

  /**
   * Sends one command whose name and arguments the caller narrowed as a pair.
   * The fake answers through the same switch every tuple call uses.
   */
  commandWith<K extends CommandName>(name: K, args: CommandArgs<K>): Promise<CommandResultMap[K]> {
    return this.command(...([name, args] as unknown as CommandCallTuple<K>));
  }

  async subscribe(handlers: SubscriptionHandlers): Promise<void> {
    const { space } = this.runtime;
    space.handlers = handlers;
    if (space.outdatedRelease !== null) this.onOutdated?.(space.outdatedRelease);
    this.setConnected(true);
    // A real Space answers a subscribe with one snapshot frame, which a page
    // that asked for no cursor reads as its first page of the record.
    await Promise.resolve();
    if (space.deferSubscribeSnapshot) return;
    handlers.onSnapshot?.([], "", false);
  }

  async close(): Promise<void> {
    this.runtime.space.handlers = null;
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
    const { space, harness, emit, vault } = this.runtime;
    const { gates, botRegistry, botCounts } = harness;
    const account = space.account;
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
    const ctx = contextFor(this, this.runtime);
    const {
      botFor,
      computerFor,
      canUseBot,
      derivedWorkspaceDir,
      viewerBot,
      ensureInitialBot,
      project,
      providerEntry,
      modelEntry,
      recordGroupThread,
      readsGroup,
      boardRole,
      boardFor,
      groupRole,
      requireGroupPost,
      requireTask,
      requireTaskManager,
      nextTaskId,
      nextBoardId,
      addTaskMessage,
      taskState,
      sameNotificationScope,
      packageView,
      browseEntry,
      previewFor,
    } = ctx;
    switch (name) {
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
          if (gates.listGate) await gates.listGate;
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
      case "thread_archive": {
        const asked = args as { chat: string; thread: string; archived: boolean };
        const summary = space.groupThreads.find(
          (known) => known.thread.chat === asked.chat && known.thread.id === asked.thread,
        );
        if (!summary) throw refuseCommand("not_found", "no such Thread");
        if (asked.archived) summary.thread.archived_at = "2026-01-02T00:00:00.000Z";
        else delete summary.thread.archived_at;
        space.tasks = space.tasks.map((task) =>
          task.group === asked.chat &&
          (task.thread === asked.thread || task.root_message === asked.thread)
            ? { ...task, archived_at: summary.thread.archived_at }
            : task,
        );
        emit("neha.thread.archived", {
          chat: asked.chat,
          thread: asked.thread,
          archived: asked.archived,
          source: "manual",
        });
        return {
          chat: asked.chat,
          thread: asked.thread,
          archived: asked.archived,
        } satisfies CommandResultMap["thread_archive"];
      }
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
        const asked = args as { active: boolean; conversation: string | null; thread?: string };
        space.presenceReports.push(asked);
        return {} satisfies CommandResultMap["presence_report"];
      }
      case "read_state_list": {
        const threads = Object.entries(space.readWatermarks)
          .filter(([key]) => key.includes("/"))
          .flatMap(([key, row]) => {
            const sep = key.indexOf("/");
            if (sep <= 0 || sep >= key.length - 1) return [];
            return [
              {
                conversation: key.slice(0, sep),
                thread: key.slice(sep + 1),
                read_seq: row.read_seq,
                manual_unread: row.manual_unread,
              },
            ];
          });
        const conversations = Object.entries(space.readWatermarks)
          .filter(([key]) => !key.includes("/"))
          .map(([conversation, row]) => ({
            conversation,
            read_seq: row.read_seq,
            manual_unread: row.manual_unread,
            has_unread: row.manual_unread,
            has_main_unread: false,
            has_mention: false,
            unread_threads: [],
          }));
        return {
          baseline_seq: space.readBaselineSeq,
          conversations,
          threads,
        } satisfies CommandResultMap["read_state_list"];
      }
      case "read_mark": {
        const asked = args as { conversation: string; thread?: string; seq: string };
        space.readMarks.push(asked);
        const key = asked.thread ? `${asked.conversation}/${asked.thread}` : asked.conversation;
        const existing = space.readWatermarks[key];
        const nextSeq =
          existing && BigInt(existing.read_seq) > BigInt(asked.seq) ? existing.read_seq : asked.seq;
        space.readWatermarks[key] = { read_seq: nextSeq, manual_unread: false };
        return {
          conversation: asked.conversation,
          ...(asked.thread ? { thread: asked.thread } : {}),
          read_seq: nextSeq,
          manual_unread: false,
        } satisfies CommandResultMap["read_mark"];
      }
      case "read_mark_unread": {
        const asked = args as { conversation: string; thread?: string; unread?: boolean };
        const unread = asked.unread !== false;
        space.readUnreadToggles.push({ ...asked, unread });
        const key = asked.thread ? `${asked.conversation}/${asked.thread}` : asked.conversation;
        const existing = space.readWatermarks[key];
        const readSeq = existing?.read_seq ?? "0";
        space.readWatermarks[key] = { read_seq: readSeq, manual_unread: unread };
        return {
          conversation: asked.conversation,
          ...(asked.thread ? { thread: asked.thread } : {}),
          read_seq: readSeq,
          manual_unread: unread,
        } satisfies CommandResultMap["read_mark_unread"];
      }
      case "read_mark_all_threads": {
        const asked = args as { conversation: string };
        const marked: CommandResultMap["read_mark"][] = [];
        for (const [key, row] of Object.entries(space.readWatermarks)) {
          if (!key.startsWith(`${asked.conversation}/`)) continue;
          const thread = key.slice(asked.conversation.length + 1);
          row.manual_unread = false;
          marked.push({
            conversation: asked.conversation,
            thread,
            read_seq: row.read_seq,
            manual_unread: false,
          });
        }
        return {
          conversation: asked.conversation,
          marked,
        } satisfies CommandResultMap["read_mark_all_threads"];
      }
      case "automation_list":
        return automationList(space, args);
      case "automation_history":
        return automationHistory(space, args);
      case "automation_update":
        return automationUpdate(space, account.id, emit, refuseCommand, args);
      case "automation_remove":
        return automationRemove(space, account.id, emit, args);
      case "automation_run":
        return automationRun(space, account.id, emit, args);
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
      case "task_set_state":
      case "task_list":
      case "task_show":
      case "task_cancel":
      case "task_reopen":
      case "task_complete":
      case "task_archive":
      case "task_archive_completed":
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
      case "preference_list":
      case "preference_set":
      case "preference_approval_mode_set":
      case "approval_exception_add":
      case "approval_exception_remove":
      case "approval_exception_toggle":
      case "space_review_model_set":
      case "digest_ack":
        return preferencesCommand(ctx, name, args);
      case "digest_snapshot": {
        const result = preferencesCommand(ctx, name, args);
        const resultGate = space.resultHolds.digest_snapshot?.shift();
        if (resultGate) await resultGate;
        return result;
      }
      case "attention_list": {
        const result = preferencesCommand(ctx, name, args);
        const resultGate = space.resultHolds.attention_list?.shift();
        if (resultGate) await resultGate;
        return result;
      }
      case "group_create":
      case "group_update":
      case "group_archive":
      case "group_member_add":
      case "group_member_remove":
      case "group_leave":
      case "group_delete":
        return groupAdminCommand(ctx, name, args);
      case "file_list":
      case "page_show":
      case "library_pin_set":
      case "page_rename":
      case "page_sharing":
      case "page_delete":
      case "page_public_link_enable":
      case "page_public_link_revoke":
        return pagesCommand(ctx, name, args);
      case "question_decide": {
        const result = messagesCommand(ctx, name, args);
        const resultGate = space.resultHolds.question_decide?.shift();
        if (resultGate) {
          return Promise.resolve(result).then(async (value) => {
            await resultGate;
            return value;
          });
        }
        return result;
      }
      case "summon_dismiss": {
        const asked = args as { summon: string };
        const item = space.attentionSummons.find((known) => known.summon === asked.summon);
        const task = space.attentionTaskRequests.find((known) => known.task === asked.summon);
        space.attentionSummons = space.attentionSummons.filter(
          (known) => known.summon !== asked.summon && !(known.tasks ?? []).includes(asked.summon),
        );
        space.attentionTaskRequests = space.attentionTaskRequests.filter(
          (known) => known.task !== asked.summon,
        );
        emit("neha.summon.dismissed", {
          summon: asked.summon,
          user: account.id,
          chat: item?.conversation ?? task?.board ?? "",
        });
        const result = { dismissed: asked.summon } satisfies CommandResultMap["summon_dismiss"];
        const resultGate = space.resultHolds.summon_dismiss?.shift();
        if (resultGate) {
          return Promise.resolve(result).then(async (value) => {
            await resultGate;
            return value;
          });
        }
        return result;
      }
      case "computer_list":
      case "computer_capabilities":
      case "computer_admin_inventory":
      case "computer_admin_stop":
      case "computer_wake":
      case "computer_stop":
      case "computer_delete":
      case "computer_ssh_probe":
      case "computer_ssh_create":
      case "computer_ssh_update":
      case "computer_create":
      case "computer_add":
      case "computer_update":
      case "computer_execution_policy_set":
      case "computer_app_grant_revoke":
      case "computer_app_foreground_policy_set":
      case "computer_rename":
      case "computer_reset":
      case "computer_revoke":
      case "computer_mcp_config_get":
      case "computer_mcp_config_set":
      case "computer_mcp_test":
        return computersCommand(ctx, name, args);
      case "bot_sharing":
      case "chat_open":
      case "bot_update":
      case "bot_delete":
      case "bot_move":
        return botsCommand(ctx, name, args);
      case "bot_template_export":
      case "bot_template_preview":
      case "bot_template_import":
      case "bot_template_publish":
      case "bot_template_status":
      case "bot_template_revoke":
      case "bot_temp_chat_create":
      case "bot_temp_chat_status":
      case "bot_temp_chat_revoke":
        return botTemplatesCommand(ctx, name, args);
      case "rule_add":
      case "rule_remove":
      case "memory_save":
      case "memory_remove":
        return rulesCommand(ctx, name, args);
      case "bot_active_runs":
      case "run_list":
      case "run_trace":
      case "run_item_detail":
      case "run_context":
        return runsCommand(ctx, name, args);
      case "mcp_tools":
      case "mcp_app_call":
      case "mcp_app_resource":
      case "mcp_add":
      case "mcp_preview_url":
      case "mcp_connect":
      case "mcp_disconnect":
      case "mcp_oauth_info":
      case "mcp_oauth_client_set":
      case "mcp_oauth_client_clear":
      case "mcp_remove":
      case "mcp_sign_in_start":
      case "mcp_sign_in_status":
      case "bot_mcp_enable":
      case "bot_mcp_disable":
        return mcpCommand(ctx, name, args);
      case "skill_detail":
      case "skill_update":
      case "skill_add":
      case "skill_remove":
      case "bot_skill_enable":
      case "bot_skill_disable":
      case "plugin_install_index":
      case "plugin_install_pinned":
      case "plugin_install_url":
      case "public_directory_search":
      case "plugin_enable":
      case "plugin_disable":
      case "plugin_remove":
        return pluginsCommand(ctx, name, args);
      case "user_list":
      case "feature_flags":
      case "labs_set":
      case "space_settings":
      case "space_update":
      case "quota_status":
      case "usage_summary":
      case "space_quota_get":
      case "space_quota_default_set":
      case "space_quota_member_set":
      case "space_quotas_update":
      case "space_limits_update":
      case "web_search_get":
      case "space_web_search_set":
      case "personal_web_search_set":
      case "web_search_test":
      case "user_set_role":
      case "user_transfer":
      case "subagent_list":
        return workspaceCommand(ctx, name, args);
      case "subagent_stop": {
        const asked = args as { subagent: string };
        space.stoppedSubagents.push(asked.subagent);
        const keep = <T extends { background?: Array<{ subagent: string }> }>(entry: T): T => {
          if (!entry.background?.some((item) => item.subagent === asked.subagent)) return entry;
          const background = entry.background.filter((item) => item.subagent !== asked.subagent);
          return { ...entry, background };
        };
        space.chats = space.chats.map(keep);
        space.groups = space.groups.map(keep);
        space.groupThreads = space.groupThreads.map(keep);
        return {
          subagent: asked.subagent,
          status: "cancelled",
          runs: [],
        } satisfies CommandResultMap["subagent_stop"];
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
        const asked = args as { query: string; before?: unknown };
        space.searches.push(asked as unknown as Record<string, unknown>);
        if (space.searchDelay) await space.searchDelay();
        if (asked.before !== undefined) {
          return (space.searchOlderAnswers[asked.query] ?? {
            groups: [],
          }) satisfies CommandResultMap["search"];
        }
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
      case "approval_list": {
        // Like the Space's JSON, each answer carries its own copies, and names
        // only the approvals the User may still answer: the asked Chat's, or
        // every Chat's when the call names none.
        const asked = args as { chat?: string };
        if (gates.approvalGate) await gates.approvalGate;
        return fakeApprovalList(
          space,
          botRegistry,
          account.id,
          asked.chat,
        ) satisfies CommandResultMap["approval_list"];
      }
      case "question_list": {
        const asked = args as { conversation: string };
        if (gates.questionGate) await gates.questionGate;
        return JSON.parse(
          JSON.stringify(
            space.questions
              .filter((question) => question.chat === asked.conversation)
              .map((question) => ({
                ...question,
                ...fakeQuestionAudience(space, question, account.id),
              })),
          ),
        ) satisfies CommandResultMap["question_list"];
      }
      case "message_send": {
        if (gates.sendGate) await gates.sendGate;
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
            locale?: string;
          };
          // The Message-level tests assert the routing arguments; the locale
          // is covered by the composer's own command test, so keep the
          // historical `sent` shape for the many App tests.
          const recorded = { ...sent } as { locale?: string };
          delete recorded.locale;
          space.sent.push(recorded);
          if (sent.app_context && sent.app_context.length > 0) {
            space.appContextsSent.push({ chat: sent.chat, entries: sent.app_context });
          }
          space.sends += 1;
          const group = space.groups.find((known) => known.id === sent.chat);
          const board = group ? undefined : space.boards.find((known) => known.board === sent.chat);
          if (group ?? board) {
            if (group?.archived === true) throw refuseCommand("conflict", "the Group is archived");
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
            if (gates.sendAckGate) await gates.sendAckGate;
            if (gates.sendAckLost !== null) {
              const lost = gates.sendAckLost;
              gates.sendAckLost = null;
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
          if (gates.sendAckGate) await gates.sendAckGate;
          if (gates.sendAckLost !== null) {
            const lost = gates.sendAckLost;
            gates.sendAckLost = null;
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
          if (gates.decideGate) await gates.decideGate;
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
          const requested = waiting ?? (groupCard && "run" in groupCard ? groupCard : null);
          const appScope =
            requested?.lasting_scope &&
            typeof requested.lasting_scope === "object" &&
            "app_grant" in requested.lasting_scope
              ? requested.lasting_scope.app_grant
              : null;
          if (
            decided.allow &&
            decided.lasting &&
            requested &&
            (requested.reason === "app_access" || requested.reason === "app_foreground") &&
            appScope
          ) {
            const known = space.computers.find((entry) => entry.id === appScope.computer);
            if (known) {
              const previous = (known.app_grants ?? []).find(
                (grant) => grant.app_id === appScope.app_id,
              );
              const allowForeground =
                requested.reason === "app_foreground" ? true : appScope.allow_foreground;
              const grant = {
                app_id: appScope.app_id,
                app_name: requested.app?.app_name ?? appScope.app_name,
                allow_foreground: allowForeground,
                granted_at: previous?.granted_at ?? new Date().toISOString(),
              };
              known.app_grants = [
                ...(known.app_grants ?? []).filter((entry) => entry.app_id !== appScope.app_id),
                grant,
              ];
              emit("neha.computer.app_grant_set", {
                computer: known.id,
                app_id: grant.app_id,
                app_name: grant.app_name,
                allow_foreground: grant.allow_foreground,
              });
              ctx.onComputerChanged(known.id);
            }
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
              ...(known.owner === space.account.id ? {} : { working_dir: "" }),
            },
            // The caller's Chat, or null for an allowed User who has none yet.
            chat: own ? project(own) : null,
          } satisfies CommandResultMap["bot_show"];
        };
        if (gates.botShowGate) {
          if (gates.botShowSnapshot) {
            const snapshot = answer();
            await gates.botShowGate;
            return snapshot;
          }
          await gates.botShowGate;
        }
        return answer();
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
        if (gates.createGate) await gates.createGate;
        space.creates.push({
          name,
          ...(asked.computer === undefined ? {} : { computer: asked.computer }),
          ...(asked.instructions === undefined ? {} : { instructions: asked.instructions }),
          ...(asked.description === undefined ? {} : { description: asked.description }),
          ...(asked.picture === undefined ? {} : { picture: asked.picture }),
        });
        botCounts.created += 1;
        const id = `b-made-${botCounts.created}`;
        const chatId = `h-made-${botCounts.created}`;
        // A Bot that names no Computer joins the owner's Space Computer, which
        // every User receives; a named one is a Computer the User owns.
        const target =
          asked.computer === undefined
            ? space.hostedComputer
            : (space.computers.find((known) => known.id === asked.computer) ??
              space.hostedComputer);
        const created: Bot = {
          id,
          owner: "u1",
          name,
          instructions: asked.instructions ?? null,
          description: asked.description ?? null,
          working_dir: workspaceDir,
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
        botRegistry[id] = created;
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
            picture: created.picture ?? { engine: "gummy", material: "lime" },
          },
          computer: { ...target },
          // The answer names the Chat by identity, the way the Space does: it
          // had not projected the Chat when it wrote the answer, so the Bot's
          // own answer is what projects it.
          chat: { id: chatId, owner: "u1", bot: id },
          user: account.id,
        } satisfies CommandResultMap["bot_create"];
      }
      case "rule_list": {
        const asked = args as { bot?: string };
        if (gates.ruleGate && asked.bot === gates.ruleGate.bot) await gates.ruleGate.gate;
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
        if (gates.holdingMemories) {
          let release!: () => void;
          const gate = new Promise<void>((resolve) => {
            release = resolve;
          });
          space.memoryHolds.push({ release });
          await gate;
        }
        return answer satisfies CommandResultMap["memory_list"];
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
        if (gates.holdStopEvent) gates.heldStopEnds.push(...ends);
        else
          for (const event of ends) {
            emit(event.kind, event.data);
            // The record delivers one event at a time; let the page apply one
            // before the next, as it does for separate frames.
            await Promise.resolve();
          }
        return { run: stopped.run, status: "cancelled" } satisfies CommandResultMap["run_stop"];
      }
      case "control_decide": {
        const decided = args as {
          run: string;
          request: string;
          take_control: boolean;
          handled?: boolean;
        };
        space.takeovers.push(decided);
        const hold = space.controlRequestDelay;
        if (hold) await hold();
        const override = space.controlRequestReply;
        if (override) {
          return {
            run: decided.run,
            user: "u1",
            ...override,
            run_status: override.run_status as RunStatus | undefined,
          } satisfies CommandResultMap["control_decide"];
        }
        const current = space.waiting[decided.run];
        if (decided.take_control && decided.handled !== true) {
          // Accepting records the answer and keeps the request apparent; the
          // claim, which this fake Space does not model, would convert it.
          const waiting: RunWait = {
            reason: "control_request",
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
          } satisfies CommandResultMap["control_decide"];
        }
        // Not now (or a withdrawal) ends the request and the Run continues.
        delete space.waiting[decided.run];
        return {
          run: decided.run,
          user: "u1",
          status: "declined",
          run_status: "running" as const,
          waiting: null,
        } satisfies CommandResultMap["control_decide"];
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
          ...(known.busy_elsewhere ? { busy_elsewhere: true } : {}),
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
          window_previews: (space.windowPreviews[requested] ?? []).map((preview) => ({
            ...preview,
          })),
        } satisfies CommandResultMap["run_show"];
      }
      case "run_usage": {
        const requested = (args as { run: string }).run;
        const known = space.runs[requested] ?? { status: "succeeded" };
        const usageSeq =
          known.usage_seq === null
            ? null
            : (known.usage_seq ?? (known.usage == null ? "0" : String(space.seq)));
        return {
          run: requested,
          usage: known.usage ?? null,
          usage_seq: usageSeq ?? "0",
        } satisfies CommandResultMap["run_usage"];
      }
      case "mcp_list": {
        const snapshot = space.servers.map((server) => ({ ...server }));
        if (gates.listGate) await gates.listGate;
        return snapshot satisfies CommandResultMap["mcp_list"];
      }
      case "skill_list": {
        const snapshot = space.skills.map((skill) => ({ ...skill }));
        if (gates.listGate) await gates.listGate;
        return snapshot satisfies CommandResultMap["skill_list"];
      }
      case "plugin_list": {
        const snapshot = space.packages.map((plugin) => ({ ...plugin }));
        if (gates.listGate) await gates.listGate;
        return snapshot satisfies CommandResultMap["plugin_list"];
      }
      case "plugin_detail": {
        const asked = args as { plugin: string };
        space.sent.push(asked);
        if (gates.detailGate) await gates.detailGate;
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
            const base = space.browse.indexes[known.index]?.url;
            return {
              ...known,
              installed: installed !== undefined,
              installed_version: installed?.version ?? null,
              update_available:
                installed !== undefined &&
                known.update_available &&
                (base === "builtin://official"
                  ? installed.digest !== previewFor(known, base).digest &&
                    !isNewerVersion(installed.version, known.version)
                  : installed.version !== known.version),
              keywords: [...known.keywords],
            };
          }),
          truncated: space.browse.truncated,
          public_directory_kind: space.browse.public_directory_kind ?? null,
          allow_custom_mcp_urls: space.browse.allow_custom_mcp_urls !== false,
        };
        if (gates.browseGate) await gates.browseGate;
        return snapshot satisfies CommandResultMap["plugin_browse"];
      }
      case "plugin_preview_index": {
        const asked = args as { index: string; name: string };
        space.sent.push(asked);
        if (gates.previewGate) await gates.previewGate;
        const entry = browseEntry(asked.index, asked.name);
        if (!entry) throw refuseCommand("not_found", "no such package in the index");
        return previewFor(entry, asked.index) satisfies CommandResultMap["plugin_preview_index"];
      }
      case "plugin_preview": {
        const asked = args as { source: string };
        space.sent.push(asked);
        if (gates.previewGate) await gates.previewGate;
        return (space.sourcePreviews[asked.source] ??
          indexPreview(indexEntry({ name: "custom", version: null }), {
            source: asked.source,
            digest: `sha256:${"4".repeat(64)}`,
          })) satisfies CommandResultMap["plugin_preview"];
      }
      case "plugin_preview_url": {
        const asked = args as UrlPreviewRequest;
        space.sent.push(asked);
        if (gates.previewGate) await gates.previewGate;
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
      case "vault_list":
      case "vault_set":
      case "vault_remove":
      case "vault_update":
      case "vault_replace":
      case "vault_submit":
      case "vault_submit_scoped":
      case "vault_decline": {
        const result = vault.command(name, args);
        const resultGate = space.resultHolds[name]?.shift();
        if (resultGate) {
          return Promise.resolve(result).then(async (value) => {
            await resultGate;
            return value;
          });
        }
        return result;
      }
      case "catalog_list":
      case "catalog_status":
      case "catalog_refresh":
      case "catalog_show":
      case "catalog_search":
      case "provider_preview":
      case "provider_add":
      case "provider_connect":
      case "provider_edit":
      case "provider_test":
      case "provider_remove":
      case "provider_refresh":
      case "model_default":
      case "model_set":
      case "model_reset":
        return providerCommand(space, emit, ensureInitialBot, name, args);
      case "entity_resolve": {
        const asked = (args ?? {}) as { items?: Array<{ id: string; kind?: string }> };
        const resolved = (asked.items ?? []).flatMap((item) => {
          const entity = space.resolvedEntities[`${item.kind ?? ""}:${item.id}`];
          return entity ? [structuredClone(entity)] : [];
        });
        return { resolved } satisfies CommandResultMap["entity_resolve"];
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
          | "chat_next_prompt"
          | "chat_next_prompt_cancel"
          | "computer_grant_add"
          | "computer_grant_remove"
          | "computer_permission_request"
          | "computer_apply_update"
          | "computer_set_update_policy"
          | "conversation_list"
          | "mcp_sign_in_finish"
          | "model_reset"
          | "model_set"
          | "model_set_enabled"
          | "provider_preview"
          | "control_release"
          | "background_process_list"
          | "background_process_inspect"
          | "background_process_stop"
          | "deferred_wake_list"
          | "deferred_wake_cancel"
          | "automation_create"
          | "automation_webhook_secret_generate"
          | "automation_webhook_test"
          | "automation_fire"
          | "subagent_show"
          | "subagent_stop"
          | "skill_draft_show"
          | "skill_draft_confirm"
          | "skill_draft_dismiss"
          | "skill_save_undo"
          | "task_complete"
          | "task_status_refresh"
          | "work_plan_clear";
        const unsupported: UnsupportedCommandName = name;
        throw new Error(`the fake Space cannot answer ${unsupported}`);
      }
    }
  }
}

export interface FakeCommandsConstructor {
  new (): FakeCommands;
  current: FakeCommands | null;
}

export function createFakeCommandsClass(runtime: FakeSpaceRuntime): FakeCommandsConstructor {
  return class BoundFakeCommands extends FakeCommands {
    static override get current(): FakeCommands | null {
      return runtime.harness.currentCommands.current as FakeCommands | null;
    }

    static override set current(value: FakeCommands | null) {
      runtime.harness.currentCommands.current = value;
    }

    constructor() {
      super(runtime);
    }
  };
}

function emitComputerChangedFor(runtime: FakeSpaceRuntime, computer: string): void {
  const current = runtime.harness.currentCommands.current as FakeCommands | null;
  current?.onComputerChanged?.(computer);
}

// The ephemeral notice the real Space sends outside the record stream.
export function emitComputerChanged(computer: string): void {
  emitComputerChangedFor(defaultRuntime, computer);
}

function emitWindowPreviewsChangedFor(
  runtime: FakeSpaceRuntime,
  run: string,
  previews: WindowPreviewView[],
): void {
  runtime.space.windowPreviews[run] = previews.map((preview) => ({ ...preview }));
  const current = runtime.harness.currentCommands.current as FakeCommands | null;
  current?.onWindowPreviewsChanged?.(run, previews);
}
// The ephemeral notice the real Space sends outside the record stream.
export function emitWindowPreviewsChanged(run: string, previews: WindowPreviewView[]): void {
  emitWindowPreviewsChangedFor(defaultRuntime, run, previews);
}

export interface FakeSpaceInstance {
  /** Mutable state, fixtures, and hold/release helpers for this isolated Space. */
  space: FakeSpace;
  /** Bound `FakeCommands` constructor scoped strictly to this Space instance. */
  FakeCommands: FakeCommandsConstructor;
  /** Creates a new `FakeCommands` transport bound to this Space instance. */
  createCommands: () => FakeCommands;
  /** Emits a live record event to this Space's subscribed handler. */
  emit: Emit;
  /** Emits an ephemeral computer-changed notice to this Space's active transport. */
  emitComputerChanged: (computer: string) => void;
  /** Emits an ephemeral window-previews-changed notice on this Space. */
  emitWindowPreviewsChanged: (run: string, previews: WindowPreviewView[]) => void;
  /** Spies on `globalThis.fetch` to serve Files, Pages, and sign-out from this Space. */
  serveFiles: () => ReturnType<typeof serveFiles>;
  /** Resets this Space's state, gates, bot registry, vault holds, and current transport. */
  reset: () => void;
}

/**
 * Creates a completely isolated fake Space with its own mutable state, gates,
 * bot registry, Vault holds, and bound `FakeCommands` constructor.
 */
export function createFakeSpace(): FakeSpaceInstance {
  const runtime = createFakeSpaceRuntime();
  const BoundFakeCommands = createFakeCommandsClass(runtime);
  return {
    space: runtime.space,
    FakeCommands: BoundFakeCommands,
    createCommands: () => new BoundFakeCommands(),
    emit: runtime.emit,
    emitComputerChanged: (computer) => emitComputerChangedFor(runtime, computer),
    emitWindowPreviewsChanged: (run, previews) =>
      emitWindowPreviewsChangedFor(runtime, run, previews),
    serveFiles: () => serveFiles(runtime.space),
    reset: () => runtime.space.reset(),
  };
}
