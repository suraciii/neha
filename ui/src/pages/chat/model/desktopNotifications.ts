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

export interface DesktopNotificationsDeps {
  accountId: () => string | null;
  bots: () => Bot[];
  chats?: () => Pick<Chat, "id" | "bot" | "bot_name">[];
  groups?: () => Group[];
  boards?: () => Pick<BoardView, "board" | "name">[];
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

function cleanName(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function createDesktopNotifications(deps: DesktopNotificationsDeps): DesktopNotifications {
  const notified = new Set<string>();
  const NOTIFIED_LIMIT = 128;
  const viewCardByRun = new Map<string, string>();
  const VIEW_CARD_LIMIT = 128;
  const taskRoutes = new Map<string, TaskRoute>();
  const TASK_ROUTE_LIMIT = 256;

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
    const accountId = deps.accountId();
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
      if (
        event.data.run != null &&
        (event.data.card?.kind === "view" || event.data.card?.kind === "widget") &&
        typeof event.data.message === "string" &&
        event.data.message !== ""
      ) {
        rememberViewCard(event.data.run, event.data.message);
      }
      if (accountId === null) return;
      const own = event.author.kind === "user" && event.author.id === accountId;
      if (own) return;
      const mentions = Array.isArray(event.data.mentions) ? event.data.mentions : [];
      if (!mentions.includes(accountId)) return;
      const chat = typeof event.data.chat === "string" ? event.data.chat : null;
      const message = typeof event.data.message === "string" ? event.data.message : null;
      if (chat === null || message === null) return;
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
      if (isViewingTarget(chat, thread)) return;
      const bot = event.author.kind === "bot" ? event.author.id : null;
      if (muted(chat, bot)) return;
      const key = `mention:${message}`;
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

    let cardMessage: string | null = null;
    if (event.kind === "neha.run.finished") {
      cardMessage = viewCardByRun.get(event.data.run) ?? null;
      viewCardByRun.delete(event.data.run);
    }
    if (accountId === null) return;

    if (event.kind === "neha.task.state_changed") {
      if (windowIsWatched()) return;
      const data = event.data as {
        task?: string;
        state?: string;
        run?: string;
        bot?: string;
        group?: string;
        thread?: string;
      };
      if (data.state !== "completed" && data.state !== "failed") return;
      if (event.acting !== accountId) return;
      if (event.author.kind !== "bot" && typeof data.bot !== "string") return;
      const route = resolveTaskRoute(data.task);
      if (route?.owner && route.owner !== accountId) return;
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
      if (muted(chat, bot)) return;
      const key = `task:${data.task ?? ""}:${data.state}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const thread =
        typeof data.thread === "string"
          ? data.thread
          : (route?.thread ??
            (typeof data.run === "string" ? effectiveThreadOfRun(data.run) : null));
      const { title, body } = formatOutcome(
        data.state === "failed" ? "failed" : "finished",
        bot,
        chat,
      );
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
      const data = event.data as {
        work?: string;
        creator?: string;
        conversation?: string;
        bot?: string;
      };
      if (data.creator !== accountId) return;
      const chat = typeof data.conversation === "string" ? data.conversation : null;
      if (chat === null || isViewingTarget(chat, null)) return;
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (muted(chat, bot)) return;
      const key = `automation-stopped:${data.work ?? chat}`;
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
      if (windowIsWatched()) return;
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
      const owner = deps.chatOf(data.run);
      if (owner === undefined) return;
      const bot = resolveBotForRun(data.run, owner, event);
      // The finished event names no Chat; the page remembered it from the
      // queue event or Chat snapshot, so every mute scope the User saved still applies.
      if (muted(owner, bot)) return;
      const failed = data.status === "failed";
      const key = `run:${data.run}`;
      if (notified.has(key)) return;
      // A failed Run may have no reply Message, so its finish event alone names
      // the failure; a successful Run opens its reply Message, or a view Card
      // it presented when it finished without prose.
      let message: string | null = null;
      if (data.status === "succeeded") {
        const reply = data.reply ?? cardMessage;
        if (reply === null) return;
        message = reply;
      } else if (!failed) {
        return;
      }
      rememberNotice(key);
      const thread = effectiveThreadOfRun(data.run);
      const { title, body } = formatOutcome(failed ? "failed" : "finished", bot, owner);
      showNativeNotification({
        title,
        body,
        chat: owner,
        ...(thread !== null ? { thread } : {}),
        message,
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
      const thread = effectiveThreadOfRun(run);
      if (isViewingTarget(owner, thread)) return;
      const bot = resolveBotForRun(run, owner, event);
      if (muted(owner, bot)) return;
      const key = `wait:${data.request ?? run}`;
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
    const thread = runId ? effectiveThreadOfRun(runId) : null;
    if (isViewingTarget(chat, thread)) return;
    const resolvedBot =
      bot ?? (runId ? (deps.botOf(runId) ?? null) : null) ?? deps.botOfChat?.(chat) ?? null;
    if (muted(chat, resolvedBot)) return;
    const key = `wait:${waiting}`;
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
