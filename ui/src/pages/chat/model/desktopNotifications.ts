// The one native notification each event may raise. The shell shows it; this
// page only decides whether the event deserves one: a quiet Run, a muted scope,
// a notification this page already raised, or a Run another client ended on
// its own all stay silent.
import type {
  BoardView,
  Bot,
  Chat,
  Group,
  NotificationScope,
  RecordEvent,
  TaskView,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  nativeNotificationsAvailable,
  showNativeNotification,
  windowIsWatched,
} from "@/shared/lib/browser";

type BoardListEntry = Pick<BoardView, "board" | "name"> &
  Partial<Pick<BoardView, "owner" | "members" | "everyone">>;

export interface DesktopNotificationsDeps {
  accountId: () => string | null;
  bots: () => Bot[];
  chats?: () => Pick<Chat, "id" | "bot" | "bot_name">[];
  groups?: () => Group[];
  boards?: () => BoardListEntry[];
  tasks?: () => Pick<TaskView, "task" | "group" | "thread" | "root_message" | "owner">[];
  users?: () => User[];
  chatOf: (run: string) => string | undefined;
  botOf: (run: string) => string | undefined;
  botOfChat?: (chat: string) => string | null;
  threadOf?: (run: string) => string | undefined;
  isRootRun?: (run: string) => boolean;
  threadOfMessage?: (message: string) => string | undefined;
  activeConversation?: () => string | null;
  activeThread?: () => string | null;
  isSubagent: (run: string) => boolean;
  isQuiet?: (run: string) => boolean;
  isTaskBoundRun?: (run: string) => boolean;
  originOf?: (run: string) => string | undefined;
  hasPendingFollowUp?: (run: string) => boolean;
  muted: (scope: NotificationScope) => boolean;
}

export interface DesktopNotifications {
  notify(event: RecordEvent): void;
}

type WaitingKind = "approval" | "question" | "credential" | "control_request";

type TaskRoute = {
  group: string;
  thread: string;
  owner?: string;
};

type SummonData = {
  summon?: string;
  message?: string;
  chat?: string;
  thread?: string;
  bot?: string;
  run?: string;
  acting?: string;
  kind?: string;
  reason?: string;
  users?: string[];
  tasks?: string[];
};

type SummonBodyKey =
  | "notify.native.summonDecision"
  | "notify.native.summonAdvice"
  | "notify.native.summonMaterial"
  | "notify.native.summonReview"
  | "notify.native.summonFallback";

function cleanName(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function summonBodyKey(kind: string | undefined): SummonBodyKey {
  switch (kind) {
    case "decision":
      return "notify.native.summonDecision";
    case "advice":
      return "notify.native.summonAdvice";
    case "material":
      return "notify.native.summonMaterial";
    case "review":
      return "notify.native.summonReview";
    default:
      return "notify.native.summonFallback";
  }
}

export function createDesktopNotifications(deps: DesktopNotificationsDeps): DesktopNotifications {
  const notified = new Set<string>();
  const NOTIFIED_LIMIT = 128;
  const viewCardByRun = new Map<string, string>();
  const VIEW_CARD_LIMIT = 128;
  const taskRoutes = new Map<string, TaskRoute>();
  const TASK_ROUTE_LIMIT = 256;
  // Runs that already raised a T1 notice in this turn: a later RunFinished for
  // the same Run stays silent instead of reporting the same wait twice.
  const t1Runs = new Set<string>();
  const T1_RUN_LIMIT = 128;

  function rememberNotice(key: string): void {
    notified.add(key);
    if (notified.size <= NOTIFIED_LIMIT) return;
    const oldest = notified.values().next().value;
    if (oldest !== undefined) notified.delete(oldest);
  }

  function rememberViewCard(run: string, message: string): void {
    viewCardByRun.delete(run);
    viewCardByRun.set(run, message);
    if (viewCardByRun.size <= VIEW_CARD_LIMIT) return;
    const oldest = viewCardByRun.keys().next().value;
    if (oldest !== undefined) viewCardByRun.delete(oldest);
  }

  function rememberTaskRoute(task: string, route: TaskRoute): void {
    taskRoutes.delete(task);
    taskRoutes.set(task, route);
    if (taskRoutes.size <= TASK_ROUTE_LIMIT) return;
    const oldest = taskRoutes.keys().next().value;
    if (oldest !== undefined) taskRoutes.delete(oldest);
  }

  function rememberT1Run(run: string): void {
    t1Runs.delete(run);
    t1Runs.add(run);
    if (t1Runs.size <= T1_RUN_LIMIT) return;
    const oldest = t1Runs.values().next().value;
    if (oldest !== undefined) t1Runs.delete(oldest);
  }

  function isT1Run(run: string): boolean {
    return t1Runs.has(run);
  }

  function resolveTaskRoute(taskId: string | undefined): TaskRoute | null {
    if (!taskId) return null;
    const live = deps.tasks?.().find((known) => known.task === taskId);
    if (live) {
      return {
        group: live.group,
        thread: live.thread || live.root_message,
        owner: live.owner,
      };
    }
    return taskRoutes.get(taskId) ?? null;
  }

  function resolveBotName(bot: string, conversation?: string | null): string | null {
    const known = cleanName(deps.bots().find((entry) => entry.id === bot)?.name);
    if (known !== null) return known;
    const fromChat = cleanName(
      deps.chats?.().find((entry) => entry.bot === bot && cleanName(entry.bot_name) !== null)
        ?.bot_name,
    );
    if (fromChat !== null) return fromChat;
    const groups = deps.groups?.() ?? [];
    if (conversation) {
      const deletedInGroup = cleanName(
        groups
          .find((entry) => entry.id === conversation)
          ?.deleted_bots?.find((entry) => entry.bot === bot)?.name,
      );
      if (deletedInGroup !== null) return deletedInGroup;
    }
    for (const group of groups) {
      const deleted = cleanName(group.deleted_bots?.find((entry) => entry.bot === bot)?.name);
      if (deleted !== null) return deleted;
    }
    return null;
  }

  function resolveActorName(event: RecordEvent, conversation?: string | null): string | null {
    if (event.author.kind === "bot") return resolveBotName(event.author.id, conversation);
    return cleanName(deps.users?.().find((known) => known.id === event.author.id)?.display_name);
  }

  function resolveContainerName(conversation: string): string | null {
    const group = cleanName(deps.groups?.().find((known) => known.id === conversation)?.name);
    if (group !== null) return group;
    return cleanName(deps.boards?.().find((known) => known.board === conversation)?.name);
  }

  function formatSubjectTitle(botName: string | null, containerName: string | null): string {
    if (botName !== null && containerName !== null) {
      return botName === containerName ? botName : `${botName} · ${containerName}`;
    }
    return botName ?? containerName ?? "Neha";
  }

  function formatOutcome(
    outcome: "finished" | "failed",
    bot: string | null,
    conversation: string,
  ): { title: string; body: string } {
    const botName = bot !== null ? resolveBotName(bot, conversation) : null;
    const containerName = resolveContainerName(conversation);
    const title = formatSubjectTitle(botName, containerName);
    const body =
      botName !== null || containerName !== null
        ? t(outcome === "failed" ? "notify.native.failed" : "notify.native.finished")
        : t(
            outcome === "failed"
              ? "notify.native.failedFallback"
              : "notify.native.finishedFallback",
          );
    return { title, body };
  }

  function formatWaiting(
    kind: WaitingKind,
    bot: string | null,
    conversation: string,
  ): { title: string; body: string } {
    const botName = bot !== null ? resolveBotName(bot, conversation) : null;
    const containerName = resolveContainerName(conversation);
    const title = formatSubjectTitle(botName, containerName);
    let body: string;
    if (kind === "approval") {
      body = t(botName !== null ? "notify.native.approval" : "notify.native.approvalFallback");
    } else if (kind === "question") {
      body = t(botName !== null ? "notify.native.question" : "notify.native.questionFallback");
    } else if (kind === "credential") {
      body = t(botName !== null ? "notify.native.credential" : "notify.native.credentialFallback");
    } else {
      body = t(
        botName !== null ? "notify.native.controlRequest" : "notify.native.controlRequestFallback",
      );
    }
    return { title, body };
  }

  function resolveBotForRun(run: string, owner: string, event: RecordEvent): string | null {
    return (
      deps.botOf(run) ??
      (event.author.kind === "bot" ? event.author.id : null) ??
      deps.botOfChat?.(owner) ??
      null
    );
  }

  function effectiveThreadOfRun(run: string): string | null {
    if (deps.isRootRun?.(run)) return null;
    return deps.threadOf?.(run) ?? null;
  }

  function isViewingTarget(conversation: string, thread: string | null): boolean {
    if (!windowIsWatched()) return false;
    if (deps.activeConversation === undefined) return true;
    if (deps.activeConversation() !== conversation) return false;
    if (thread === null) return true;
    return deps.activeThread?.() === thread;
  }

  function collectReaders(
    owner: string | undefined,
    members: Group["members"] | undefined,
    everyone: unknown,
  ): Set<string> | null {
    const readers = new Set<string>();
    if (typeof owner === "string" && owner !== "") readers.add(owner);
    for (const member of members ?? []) {
      const ref = member?.member;
      if (ref?.kind === "user" && typeof ref.id === "string") readers.add(ref.id);
    }
    if (everyone != null) {
      const users = deps.users?.();
      if (users === undefined) return null;
      for (const user of users) readers.add(user.id);
    }
    return readers;
  }

  function containerReaders(chat: string): Set<string> | null {
    const group = deps.groups?.().find((entry) => entry.id === chat);
    if (group !== undefined) {
      return collectReaders(group.owner, group.members, group.everyone);
    }
    const board = deps.boards?.().find((entry) => entry.board === chat);
    if (board !== undefined) {
      return collectReaders(board.owner, board.members, board.everyone);
    }
    return null;
  }

  function canReceiveAnnouncement(chat: string, accountId: string): boolean {
    const group = deps.groups?.().find((entry) => entry.id === chat);
    if (group !== undefined) {
      if (group.owner === accountId) return true;
      if (group.everyone != null) return true;
      return (group.members ?? []).some(
        (member) => member.member?.kind === "user" && member.member.id === accountId,
      );
    }
    return deps.boards?.().some((entry) => entry.board === chat) === true;
  }

  function notify(event: RecordEvent): void {
    if (event.kind === "neha.task.created") {
      const data = event.data as {
        task?: string;
        group?: string;
        root_message?: string;
        owner?: string;
      };
      if (
        typeof data.task === "string" &&
        typeof data.group === "string" &&
        typeof data.root_message === "string"
      ) {
        rememberTaskRoute(data.task, {
          group: data.group,
          thread: data.root_message,
          ...(typeof data.owner === "string" ? { owner: data.owner } : {}),
        });
      }
      return;
    }

    if (!nativeNotificationsAvailable()) return;

    if (
      event.kind === "neha.message.added" &&
      event.data.run != null &&
      (event.data.card?.kind === "view" || event.data.card?.kind === "widget") &&
      typeof event.data.message === "string" &&
      event.data.message !== ""
    ) {
      rememberViewCard(event.data.run, event.data.message);
    }
    let cardMessage: string | null = null;
    if (event.kind === "neha.run.finished") {
      cardMessage = viewCardByRun.get(event.data.run) ?? null;
      viewCardByRun.delete(event.data.run);
    }

    const accountId = deps.accountId();
    if (accountId === null) return;
    const muted = (chat: string | null, bot: string | null): boolean => {
      if (deps.muted({ kind: "space" })) return true;
      // Chat, Group, and Board ids are globally unique, so a mute saved for
      // this conversation can be consulted without every list loaded.
      if (
        chat !== null &&
        (deps.muted({ kind: "group", group: chat }) || deps.muted({ kind: "board", board: chat }))
      ) {
        return true;
      }
      return bot !== null && deps.muted({ kind: "bot", bot });
    };

    if (event.kind === "neha.message.added") {
      // A Bot's free-text `@` never pushes a User; structured summons are the
      // only Bot-to-User call. Fail closed on any Bot-authored mention.
      if (event.author.kind !== "user") return;
      const own = event.author.id === accountId;
      if (own) return;
      const chat = typeof event.data.chat === "string" ? event.data.chat : null;
      const message = typeof event.data.message === "string" ? event.data.message : null;
      if (chat === null || message === null) return;
      const mentions = Array.isArray(event.data.mentions) ? event.data.mentions : [];
      const allBots = event.data.all_bots === true;
      const readers = allBots ? null : containerReaders(chat);
      const broadcast =
        allBots ||
        (readers !== null && readers.size > 1 && [...readers].every((id) => mentions.includes(id)));
      const rawData = event.data as Record<string, unknown>;
      const rawThread =
        typeof rawData.thread_id === "string" && rawData.thread_id !== message
          ? rawData.thread_id
          : null;
      const replyThread =
        typeof rawData.reply_to === "string"
          ? (deps.threadOfMessage?.(rawData.reply_to) ?? rawData.reply_to)
          : null;
      const runThread =
        typeof event.data.run === "string" ? effectiveThreadOfRun(event.data.run) : null;
      const thread = rawThread ?? replyThread ?? runThread;

      if (broadcast) {
        if (!canReceiveAnnouncement(chat, accountId)) return;
        if (windowIsWatched()) return;
        if (muted(chat, null)) return;
        const key = `announce:${message}`;
        if (notified.has(key)) return;
        rememberNotice(key);
        const container = resolveContainerName(chat) ?? "Neha";
        const actor = resolveActorName(event, chat);
        showNativeNotification({
          title: container,
          body:
            actor !== null
              ? t("notify.native.announcement", { actor })
              : t("notify.native.announcementFallback"),
          chat,
          ...(thread !== null ? { thread } : {}),
          message,
        });
        return;
      }

      if (!mentions.includes(accountId)) return;
      if (typeof event.data.run === "string") rememberT1Run(event.data.run);
      if (windowIsWatched()) return;
      if (muted(chat, null)) return;
      const key = `t1:mention:${message}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const container = resolveContainerName(chat) ?? "Neha";
      const actor = resolveActorName(event, chat);
      showNativeNotification({
        title: container,
        body:
          actor !== null
            ? t("notify.native.mentioned", { actor })
            : t("notify.native.mentionedFallback"),
        chat,
        ...(thread !== null ? { thread } : {}),
        message,
      });
      return;
    }

    if (event.kind === "neha.summon.added") {
      const data = event.data as unknown as SummonData;
      if (
        typeof data.summon !== "string" ||
        typeof data.message !== "string" ||
        typeof data.chat !== "string" ||
        typeof data.bot !== "string" ||
        typeof data.run !== "string" ||
        typeof data.acting !== "string"
      ) {
        return;
      }
      const users = Array.isArray(data.users) ? data.users : [];
      const tasks = Array.isArray(data.tasks) ? data.tasks : [];
      if (users.length > 0) {
        if (!users.includes(accountId)) return;
      } else if (tasks.length > 0) {
        const ownsTask =
          deps.tasks?.().some((task) => tasks.includes(task.task) && task.owner === accountId) ??
          false;
        if (data.acting !== accountId && !ownsTask) return;
      } else if (data.acting !== accountId) {
        return;
      }
      rememberT1Run(data.run);
      if (windowIsWatched()) return;
      if (muted(data.chat, data.bot)) return;
      const key = `t1:summon:${data.summon}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const botName = resolveBotName(data.bot, data.chat);
      const containerName = resolveContainerName(data.chat);
      const thread = typeof data.thread === "string" && data.thread !== "" ? data.thread : null;
      showNativeNotification({
        title: formatSubjectTitle(botName, containerName),
        body: t(summonBodyKey(data.kind)),
        chat: data.chat,
        ...(thread !== null ? { thread } : {}),
        message: data.message,
      });
      return;
    }

    if (event.kind === "neha.task.state_changed") {
      const data = event.data as {
        task?: string;
        state?: string;
        run?: string;
        bot?: string;
        group?: string;
        thread?: string;
      };
      // Default Group/Board Task completion is T3a; only a failed Task is T1.
      if (data.state !== "failed") return;
      const route = resolveTaskRoute(data.task);
      if (event.author.kind !== "bot" && typeof data.bot !== "string") return;
      // The server addresses a failed Task to its owner; `acting` only fills
      // in when the Task's route or owner is unknown.
      if (route?.owner) {
        if (route.owner !== accountId) return;
      } else if (event.acting !== accountId) {
        return;
      }
      const chat =
        typeof data.group === "string"
          ? data.group
          : (route?.group ??
            (typeof data.run === "string" ? (deps.chatOf(data.run) ?? null) : null));
      if (chat === null) return;
      const bot =
        typeof data.bot === "string"
          ? data.bot
          : event.author.kind === "bot"
            ? event.author.id
            : typeof data.run === "string"
              ? (deps.botOf(data.run) ?? null)
              : null;
      if (typeof data.run === "string") rememberT1Run(data.run);
      if (windowIsWatched()) return;
      if (muted(chat, bot)) return;
      const key = `t1:task:${data.task ?? ""}:failed`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const thread =
        typeof data.thread === "string"
          ? data.thread
          : (route?.thread ??
            (typeof data.run === "string" ? effectiveThreadOfRun(data.run) : null));
      const { title, body } = formatOutcome("failed", bot, chat);
      showNativeNotification({
        title,
        body,
        chat,
        ...(thread !== null ? { thread } : {}),
        message: null,
      });
      return;
    }

    if (event.kind === "neha.automation.stopped") {
      if (windowIsWatched()) return;
      const data = event.data as {
        work?: string;
        creator?: string;
        conversation?: string;
        bot?: string;
      };
      if (data.creator !== accountId) return;
      const chat = typeof data.conversation === "string" ? data.conversation : null;
      if (chat === null) return;
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (muted(chat, bot)) return;
      const key = `t1:automation-stopped:${data.work ?? chat}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      showNativeNotification({
        title: t("notify.native.automationStoppedTitle"),
        body: t("notify.native.automationStoppedBody"),
        chat,
        message: null,
      });
      return;
    }

    if (event.kind === "neha.run.finished") {
      const data = event.data;
      // An older record may carry a `quiet` key the current payload no longer
      // names; only a boolean quiet or a quiet Run tracked at queue time hides
      // the notice. Subagents and Board Task Runs settle through their parent
      // reply or terminal Task transition instead.
      const quiet = (data as Record<string, unknown>).quiet;
      if (
        quiet === true ||
        deps.isQuiet?.(data.run) === true ||
        deps.isSubagent(data.run) ||
        deps.isTaskBoundRun?.(data.run) === true ||
        event.acting !== accountId
      ) {
        return;
      }
      const failed = data.status === "failed";
      const succeeded = data.status === "succeeded";
      if (!failed && !succeeded) return;
      const owner = deps.chatOf(data.run);
      if (owner === undefined) return;
      const bot = resolveBotForRun(data.run, owner, event);
      const origin = deps.originOf?.(data.run);
      if (origin === "subagent" || (failed && origin === "board_task")) return;
      if (isT1Run(data.run)) return;
      if (failed) {
        rememberT1Run(data.run);
        if (windowIsWatched()) return;
        if (muted(owner, bot)) return;
        const key = `t1:run:${data.run}:failed`;
        if (notified.has(key)) return;
        rememberNotice(key);
        const thread = effectiveThreadOfRun(data.run);
        const { title, body } = formatOutcome("failed", bot, owner);
        showNativeNotification({
          title,
          body,
          chat: owner,
          ...(thread !== null ? { thread } : {}),
          message: null,
        });
        return;
      }
      // A successful Run is a T2 result only for a final 1:1 Chat reply (or an
      // Automation result); Group/Board turns, process-event follow-ups,
      // pending follow-ups, and silent NO_REPLY finishes stay in the app.
      if (windowIsWatched()) return;
      if (muted(owner, bot)) return;
      const reply = data.reply ?? cardMessage;
      if (reply === null) return;
      if (origin === "process_event" || origin === "board_task") return;
      if (data.subagents_pending === true) return;
      if (deps.hasPendingFollowUp?.(data.run) === true) return;
      if (origin !== "automation") {
        const chats = deps.chats?.();
        if (chats !== undefined && !chats.some((chat) => chat.id === owner)) return;
      }
      const key = `t2:run:${data.run}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const thread = effectiveThreadOfRun(data.run);
      const { title, body } = formatOutcome("finished", bot, owner);
      showNativeNotification({
        title,
        body,
        chat: owner,
        ...(thread !== null ? { thread } : {}),
        message: reply,
      });
      return;
    }

    if (event.kind === "neha.run.waiting") {
      const data = event.data;
      // Only a control request asks the User to act; a control wait is the
      // User holding the screen, and an answered request is already settled.
      const reason: string = data.reason;
      if ((reason !== "control_request" && reason !== "takeover") || data.answer != null) {
        return;
      }
      if (event.acting !== accountId) return;
      const run = data.run;
      if (deps.isSubagent(run)) return;
      const owner = deps.chatOf(run);
      if (owner === undefined) return;
      rememberT1Run(run);
      const thread = effectiveThreadOfRun(run);
      if (isViewingTarget(owner, thread)) return;
      const bot = resolveBotForRun(run, owner, event);
      if (muted(owner, bot)) return;
      const key = `t1:wait:control_request:${data.request ?? run}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const { title, body } = formatWaiting("control_request", bot, owner);
      // The request text stays in the page: the system notice says only what
      // kind of decision waits, never the work content.
      showNativeNotification({
        title,
        body,
        chat: owner,
        ...(thread !== null ? { thread } : {}),
        message: null,
      });
      return;
    }

    let waiting: string | null;
    let chat: string | null;
    let acting: string | null;
    let bot: string | null;
    let runId: string | null = null;
    let waitKind: WaitingKind;
    if (event.kind === "neha.approval.requested") {
      // Only the full ask names the Chat and the Acting User; the Group
      // projection leaves the notification to the Acting User's own page.
      if (!("chat" in event.data)) return;
      waiting = event.data.approval;
      chat = event.data.chat;
      acting = event.data.acting;
      bot = event.data.bot;
      runId = typeof event.data.run === "string" ? event.data.run : null;
      waitKind = "approval";
    } else if (event.kind === "neha.question.requested") {
      const data = event.data;
      waiting = data.question;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
      runId = typeof data.run === "string" ? data.run : null;
      waitKind = "question";
    } else if (event.kind === "neha.vault.requested") {
      const data = event.data;
      waiting = data.request;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
      runId = typeof data.run === "string" ? data.run : null;
      waitKind = "credential";
    } else {
      return;
    }
    if (chat === null || acting !== accountId) return;
    if (runId !== null) rememberT1Run(runId);
    const thread = runId ? effectiveThreadOfRun(runId) : null;
    if (isViewingTarget(chat, thread)) return;
    const resolvedBot =
      bot ?? (runId ? (deps.botOf(runId) ?? null) : null) ?? deps.botOfChat?.(chat) ?? null;
    if (muted(chat, resolvedBot)) return;
    const key = `t1:wait:${waitKind}:${waiting}`;
    if (notified.has(key)) return;
    rememberNotice(key);
    const { title, body } = formatWaiting(waitKind, resolvedBot, chat);
    showNativeNotification({
      title,
      body,
      chat,
      ...(thread !== null ? { thread } : {}),
      message: null,
    });
  }

  return { notify };
}
