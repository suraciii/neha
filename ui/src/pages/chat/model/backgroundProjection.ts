// A Conversation's read-only background line: the Subagent Runs it names, their
// state, and the title their parent gave them. A child working in the background
// must not move the Chat's own status, Stop, Activity card, or Composer.

import type { StoreSetter } from "solid-js";
import type { Chat, RecordEvent, RunActivity } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { RunRegistry } from "./runRegistry";
import type { RunStep } from "./runs";
import type { ChatState } from "./store";
import { holdRun } from "./store";

type BackgroundItem = NonNullable<Chat["background"]>[number];

export interface BackgroundDeps {
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  registry: Pick<
    RunRegistry,
    "chatOf" | "titleOf" | "isSubagent" | "noteSubagent" | "forgetSubagent" | "subagents"
  >;
  accountId: () => string | null;
  applyGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ): void;
}

export interface BackgroundProjection {
  seedBackground(conversation: string, background: BackgroundItem[] | undefined): void;
  backgroundNamesRun(run: string): boolean;
  isBackgroundRun(run: string | null | undefined): boolean;
  updateBackground(
    conversation: string,
    update: (items: BackgroundItem[]) => BackgroundItem[],
  ): void;
  backgroundRank(status: string): number;
  applyBackground(
    event: RecordEvent,
    data: Record<string, unknown>,
    chat: string | null,
    run: string | null,
  ): void;
  setBackgroundStatus(run: string, status: "running" | "waiting"): void;
  updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ): void;
  holdChatRun(chat: string, run: string, step: RunStep): void;
}

export function createBackgroundProjection(deps: BackgroundDeps): BackgroundProjection {
  // Takes a Conversation snapshot's background list for the page's own record:
  // every Run it names is a Subagent, and a Run the page held for that
  // Conversation which the snapshot no longer lists has ended.
  function seedBackground(conversation: string, background: BackgroundItem[] | undefined): void {
    if (!background) return;
    const listed = new Set(background.map((item) => item.run));
    for (const item of background) {
      deps.registry.noteSubagent(item.run, conversation, item.title);
    }
    for (const run of deps.registry.subagents()) {
      if (deps.registry.chatOf(run) === conversation && !listed.has(run)) {
        deps.registry.forgetSubagent(run);
      }
    }
  }

  // Whether a Conversation's background line still names this Run. The line is
  // the page's last word that the Run is a Subagent: a Run whose start the page
  // missed is still recognized by its end or its card.
  function backgroundNamesRun(run: string): boolean {
    const lists = [
      deps.chat.activeChat?.background,
      deps.chat.activeGroup?.background,
      ...deps.chat.chats.map((chat) => chat.background),
      ...deps.chat.groups.map((group) => group.background),
    ];
    return lists.some((items) => (items ?? []).some((item) => item.run === run));
  }

  function isBackgroundRun(run: string | null | undefined): boolean {
    return (
      deps.registry.isSubagent(run) ||
      (run !== null && run !== undefined && backgroundNamesRun(run))
    );
  }

  // Keeps one Conversation's Subagent line current wherever the page holds it:
  // the roster's copy, the open Conversation, and the Group list read the same
  // projection, so a header and its roster row never disagree.
  function updateBackground(
    conversation: string,
    update: (items: BackgroundItem[]) => BackgroundItem[],
  ): void {
    const patch = <T extends { background?: BackgroundItem[] }>(item: T): T | null => {
      const items = item.background ?? [];
      const next = update(items);
      return next === items ? null : { ...item, background: next };
    };
    const chat = deps.chat.chats.find((known) => known.id === conversation);
    const group = deps.chat.groups.find((known) => known.id === conversation);
    const activeChat = deps.chat.activeChat?.id === conversation ? deps.chat.activeChat : null;
    const activeGroup = deps.chat.activeGroup?.id === conversation ? deps.chat.activeGroup : null;
    const chatsNext = chat ? patch(chat) : null;
    const groupsNext = group ? patch(group) : null;
    const chatNext = activeChat ? patch(activeChat) : null;
    const groupNext = activeGroup ? patch(activeGroup) : null;
    if (!chatsNext && !groupsNext && !chatNext && !groupNext) return;
    deps.updateChat({
      ...(chatsNext
        ? {
            chats: deps.chat.chats.map((known) => (known.id === conversation ? chatsNext : known)),
          }
        : {}),
      ...(groupsNext
        ? {
            groups: deps.chat.groups.map((known) =>
              known.id === conversation ? groupsNext : known,
            ),
          }
        : {}),
      ...(chatNext ? { activeChat: chatNext } : {}),
      ...(groupNext ? { activeGroup: groupNext } : {}),
    });
  }

  // Whether one background state outranks another: a Run waiting for an answer
  // keeps the line while a newer turn queues behind it, and a working Run
  // outranks a queued one.
  function backgroundRank(status: string): number {
    if (status === "waiting") return 2;
    return status === "running" ? 1 : 0;
  }

  // A Subagent Run changes a Conversation's read-only background line without a
  // roster read.
  function applyBackground(
    event: RecordEvent,
    data: Record<string, unknown>,
    chat: string | null,
    run: string | null,
  ): void {
    if (!chat || !run) return;
    if (event.kind === "neha.run.finished") {
      updateBackground(chat, (items) => {
        const next = items.filter((item) => item.run !== run);
        return next.length === items.length ? items : next;
      });
      return;
    }
    const subagent = typeof data.subagent === "string" ? data.subagent : null;
    if (!subagent) return;
    const title =
      typeof data.subagent_title === "string" && data.subagent_title.length > 0
        ? data.subagent_title
        : null;
    const incoming: "running" | "queued" = event.kind === "neha.run.started" ? "running" : "queued";
    updateBackground(chat, (items) => {
      const existing = items.find((item) => item.subagent === subagent);
      // A started event carries no title: keep the one its queued event or the
      // snapshot gave it instead of falling back to a bare "Subagent".
      const kept =
        title ?? existing?.title ?? deps.registry.titleOf(run) ?? t("chat.subagent.label");
      const viewer = deps.accountId();
      const canStop =
        existing?.can_stop ?? (viewer !== undefined && event.acting === viewer ? true : undefined);
      // A newer queued turn waits behind the Run the line already names: it
      // neither downgrades the state nor takes the line over.
      const keeps =
        existing !== undefined && backgroundRank(existing.status) > backgroundRank(incoming);
      const status = keeps && existing !== undefined ? existing.status : incoming;
      const named = keeps && existing !== undefined ? existing.run : run;
      if (
        existing !== undefined &&
        existing.title === kept &&
        existing.status === status &&
        existing.run === named &&
        existing.can_stop === canStop
      ) {
        return items;
      }
      return [
        ...items.filter((item) => item.subagent !== subagent),
        {
          subagent,
          title: kept,
          status,
          run: named,
          ...(canStop !== undefined ? { can_stop: canStop } : {}),
        },
      ];
    });
  }

  function setBackgroundStatus(run: string, status: "running" | "waiting"): void {
    const conversation = deps.registry.chatOf(run);
    if (conversation === undefined) return;
    updateBackground(conversation, (items) => {
      if (!items.some((item) => item.run === run)) return items;
      return items.map((item) => (item.run === run ? { ...item, status } : item));
    });
  }

  // A Subagent Run's card belongs to no Group activity row: the Conversation
  // shows it only in the background line.
  function updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ): void {
    if (deps.registry.isSubagent(run)) return;
    deps.applyGroupActivity(run, update);
  }

  // Holds one Run in the Conversation's own projection. A Subagent Run never
  // enters it: the header, the roster badge, Stop, and the Composer read the
  // main lane alone.
  function holdChatRun(chat: string, run: string, step: RunStep): void {
    if (deps.registry.isSubagent(run)) return;
    holdRun(deps.setChatState, chat, run, step);
  }

  return {
    seedBackground,
    backgroundNamesRun,
    isBackgroundRun,
    updateBackground,
    backgroundRank,
    applyBackground,
    setBackgroundStatus,
    updateGroupActivity,
    holdChatRun,
  };
}
