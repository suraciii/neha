// The one native notification each event may raise. The shell shows it; this
// page only decides whether the event deserves one: a quiet Run, a muted scope,
// a notification this page already raised, or a Run another client ended on
// its own all stay silent.
import type { Bot, NotificationScope, RecordEvent } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  nativeNotificationsAvailable,
  showNativeNotification,
  windowIsWatched,
} from "@/shared/lib/browser";

export interface DesktopNotificationsDeps {
  accountId: () => string | null;
  bots: () => Bot[];
  chatOf: (run: string) => string | undefined;
  botOf: (run: string) => string | undefined;
  isSubagent: (run: string) => boolean;
  muted: (scope: NotificationScope) => boolean;
}

export interface DesktopNotifications {
  notify(event: RecordEvent): void;
}

export function createDesktopNotifications(deps: DesktopNotificationsDeps): DesktopNotifications {
  const notified = new Set<string>();
  const NOTIFIED_LIMIT = 128;
  const viewCardByRun = new Map<string, string>();
  const VIEW_CARD_LIMIT = 128;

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

  function botName(bot: string): string {
    return deps.bots().find((known) => known.id === bot)?.name ?? t("group.member");
  }

  function notify(event: RecordEvent): void {
    if (!nativeNotificationsAvailable()) return;
    if (event.kind === "neha.message.added") {
      if (
        event.data.run != null &&
        event.data.card?.kind === "view" &&
        typeof event.data.message === "string" &&
        event.data.message !== ""
      ) {
        rememberViewCard(event.data.run, event.data.message);
      }
      return;
    }
    let cardMessage: string | null = null;
    if (event.kind === "neha.run.finished") {
      cardMessage = viewCardByRun.get(event.data.run) ?? null;
      viewCardByRun.delete(event.data.run);
    }
    if (windowIsWatched()) return;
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
    if (event.kind === "neha.run.finished") {
      const data = event.data;
      // An older record may carry a `quiet` key the current payload no longer
      // names; only a boolean quiet hides the notice.
      const quiet = (data as Record<string, unknown>).quiet;
      if (quiet === true || event.acting !== accountId) return;
      const owner = deps.chatOf(data.run);
      if (owner === undefined) return;
      // The Run names the Bot that worked, wherever its Chat is: the reply of
      // a background Chat is not in this page's Messages.
      const bot = deps.botOf(data.run) ?? null;
      // The finished event names no Chat; the page remembered it from the
      // queue event, so every mute scope the User saved still applies.
      if (muted(owner, bot)) return;
      const name = bot === null ? t("group.member") : botName(bot);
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
      showNativeNotification({
        title: name,
        body: t(failed ? "notify.native.failed" : "notify.native.finished", { name }),
        chat: owner,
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
      const bot = deps.botOf(run) ?? (event.author.kind === "bot" ? event.author.id : null);
      if (muted(owner, bot)) return;
      const key = `wait:${data.request ?? run}`;
      if (notified.has(key)) return;
      rememberNotice(key);
      const name = bot === null ? t("group.member") : botName(bot);
      // The request text stays in the page: the system notice says only that
      // the Bot is waiting, never the work content.
      showNativeNotification({
        title: name,
        body: t("notify.native.waiting", { name }),
        chat: owner,
        message: null,
      });
      return;
    }
    let waiting: string | null;
    let chat: string | null;
    let acting: string | null;
    let bot: string | null;
    if (event.kind === "neha.approval.requested") {
      // Only the full ask names the Chat and the Acting User; the Group
      // projection leaves the notification to the Acting User's own page.
      if (!("chat" in event.data)) return;
      waiting = event.data.approval;
      chat = event.data.chat;
      acting = event.data.acting;
      bot = event.data.bot;
    } else if (event.kind === "neha.question.requested") {
      const data = event.data;
      waiting = data.question;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
    } else if (event.kind === "neha.vault.requested") {
      const data = event.data;
      waiting = data.request;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
    } else {
      return;
    }
    if (chat === null || acting !== accountId) return;
    if (muted(chat, bot)) return;
    const key = `wait:${waiting}`;
    if (notified.has(key)) return;
    rememberNotice(key);
    const name = bot === null ? t("group.member") : botName(bot);
    showNativeNotification({
      title: name,
      body: t("notify.native.waiting", { name }),
      chat,
      message: null,
    });
  }

  return { notify };
}
