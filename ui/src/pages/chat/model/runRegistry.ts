// The Run identity table: which Conversation each Run works in, which Bot and
// Thread it belongs to, and which Runs are Subagents the page must keep out of
// the Chat's own state machine. The maps are the page's memory of the events
// it has heard, not a projection it renders; `runThreads`/`rootRuns`,
// `runOrigins`, and `subagentRuns` carry version signals so reactive Thread
// and stream views pick up late updates.
import { createSignal } from "solid-js";
import type { ApprovalReviewContext } from "@/shared/api";

export interface RunRegistry {
  noteRun(run: string, chat: string, bot?: string | null, title?: unknown): void;
  noteRunContext?(run: string, origin?: unknown, externalTaint?: unknown): void;
  noteExternalPageRead?(run: string, action: string): void;
  takeExternalPageRead?(run: string, action: string): boolean;
  forgetExternalPageReads?(run: string): void;
  markExternalTaint?(run: string): void;
  reviewContextOf?(run: string): ApprovalReviewContext | undefined;
  noteActing(run: string, acting: string | null | undefined): void;
  actingOf(run: string): string | undefined;
  noteTaskBoundRun(run: string): void;
  isTaskBoundRun(run: string | null | undefined): boolean;
  isSubagent(run: string | null | undefined): boolean;
  noteSubagent(run: string, chat: string, title?: unknown, bot?: string | null): void;
  markSubagent(run: string): void;
  forgetSubagent(run: string): void;

  chatOf(run: string): string | undefined;
  botOf(run: string): string | undefined;
  originOf?(run: string): string | undefined;
  titleOf(run: string): string | undefined;
  threadOf(run: string): string | undefined;
  noteRootRun(run: string): void;
  isRootRun(run: string): boolean;
  noteMessageThread(msgId: string, thread: string, chat?: string): void;
  threadOfMessage(msgId: string): string | undefined;
  setChat(run: string, chat: string): void;
  setBot(run: string, bot: string): void;
  setTitle(run: string, title: string): void;
  setThread(run: string, thread: string, chat?: string): void;
  hasChat(run: string): boolean;
  forgetRun(run: string): void;
  forgetTitle(run: string): void;
  forgetThread(run: string): void;

  /** The Runs the page heard about for one Conversation. */
  runsIn(chat: string): string[];
  /** Every Run the page heard about, with its Conversation. */
  entries(): [string, string][];
  subagents(): string[];

  seed(chat: string): void;
  isSeeded(chat: string): boolean;
  unseed(chat: string): void;
  forgetConversation(chat: string): void;
  clear(): void;
}

export const MAX_THREAD_CACHE = 4096;

export function createRunRegistry(): RunRegistry {
  const runChats = new Map<string, string>();
  const runThreads = new Map<string, string>();
  const runThreadChats = new Map<string, string>();
  const rootRuns = new Set<string>();
  const messageThreads = new Map<string, string>();
  const messageChats = new Map<string, string>();
  const runBots = new Map<string, string>();
  const runOrigins = new Map<string, string>();
  const runActors = new Map<string, string>();
  const runTitles = new Map<string, string>();
  const runReviewContexts = new Map<string, ApprovalReviewContext>();
  const pendingExternalPageReads = new Map<string, Set<string>>();
  const subagentRuns = new Set<string>();
  const taskBoundRuns = new Set<string>();
  const seeded = new Set<string>();
  const [threadVersion, setThreadVersion] = createSignal(0);
  const [originVersion, setOriginVersion] = createSignal(0);
  const [subagentVersion, setSubagentVersion] = createSignal(0);
  const bumpThreads = () => setThreadVersion((version) => version + 1);
  const bumpOrigins = () => setOriginVersion((version) => version + 1);
  const bumpSubagents = () => setSubagentVersion((version) => version + 1);

  return {
    noteRun: (run, chat, bot, title) => {
      if (!runChats.has(run)) runChats.set(run, chat);
      if (bot) runBots.set(run, bot);
      if (typeof title === "string" && title.length > 0) runTitles.set(run, title);
    },
    noteRunContext: (run, origin, externalTaint) => {
      if (typeof origin === "string" && runOrigins.get(run) !== origin) {
        runOrigins.set(run, origin);
        bumpOrigins();
      }
      const previous = runReviewContexts.get(run);
      const previouslyTainted =
        previous === "process_wake_external" ||
        previous === "automation_external" ||
        previous === "external_content";
      // A Run's external taint is monotonic: an update that omits the flag (or
      // replays a clean queued event) never clears what an external read or a
      // tainted enqueue already marked.
      const external = externalTaint === true || previouslyTainted;
      let context: ApprovalReviewContext | undefined;
      if (origin === "process_event") {
        context = external ? "process_wake_external" : "process_wake";
      } else if (origin === "automation") {
        context = external ? "automation_external" : "automation";
      } else if (origin === "subagent" || origin === "subagent_delivery") {
        context = "subagent";
      } else if ((origin === "user" || origin === "board_task") && external) {
        context = "external_content";
      }
      if (context !== undefined) runReviewContexts.set(run, context);
    },
    noteExternalPageRead: (run, action) => {
      let actions = pendingExternalPageReads.get(run);
      if (!actions) {
        actions = new Set<string>();
        pendingExternalPageReads.set(run, actions);
      }
      actions.add(action);
    },
    takeExternalPageRead: (run, action) => {
      const actions = pendingExternalPageReads.get(run);
      if (!actions) return false;
      const existed = actions.delete(action);
      if (actions.size === 0) pendingExternalPageReads.delete(run);
      return existed;
    },
    forgetExternalPageReads: (run) => {
      pendingExternalPageReads.delete(run);
    },
    markExternalTaint: (run) => {
      const current = runReviewContexts.get(run);
      if (current === "process_wake") {
        runReviewContexts.set(run, "process_wake_external");
      } else if (current === "automation") {
        runReviewContexts.set(run, "automation_external");
      } else if (current === undefined) {
        runReviewContexts.set(run, "external_content");
      }
    },
    reviewContextOf: (run) => runReviewContexts.get(run),
    noteActing: (run, acting) => {
      if (typeof acting !== "string" || acting === "") return;
      runActors.set(run, acting);
    },
    actingOf: (run) => runActors.get(run),
    noteTaskBoundRun: (run) => {
      taskBoundRuns.add(run);
    },
    isTaskBoundRun: (run) => run !== null && run !== undefined && taskBoundRuns.has(run),
    isSubagent: (run) => {
      subagentVersion();
      return run !== null && run !== undefined && subagentRuns.has(run);
    },
    noteSubagent: (run, chat, title, bot) => {
      if (!subagentRuns.has(run)) {
        subagentRuns.add(run);
        bumpSubagents();
      }
      if (typeof title === "string" && title.length > 0) runTitles.set(run, title);
      if (chat.length > 0) {
        if (!runChats.has(run)) runChats.set(run, chat);
        if (bot) runBots.set(run, bot);
      }
    },
    markSubagent: (run) => {
      if (!subagentRuns.has(run)) {
        subagentRuns.add(run);
        bumpSubagents();
      }
    },
    forgetSubagent: (run) => {
      if (subagentRuns.delete(run)) bumpSubagents();
      runTitles.delete(run);
    },

    chatOf: (run) => runChats.get(run),
    botOf: (run) => runBots.get(run),
    originOf: (run) => {
      originVersion();
      return runOrigins.get(run);
    },
    titleOf: (run) => runTitles.get(run),
    threadOf: (run) => {
      threadVersion();
      return runThreads.get(run);
    },
    noteRootRun: (run) => {
      if (rootRuns.has(run)) return;
      rootRuns.add(run);
      bumpThreads();
    },
    isRootRun: (run) => {
      threadVersion();
      return rootRuns.has(run);
    },
    noteMessageThread: (msgId, thread, chat) => {
      messageThreads.set(msgId, thread);
      if (chat) messageChats.set(msgId, chat);
      while (messageThreads.size > MAX_THREAD_CACHE) {
        const oldest = messageThreads.keys().next().value;
        if (oldest === undefined) break;
        messageThreads.delete(oldest);
        messageChats.delete(oldest);
      }
    },
    threadOfMessage: (msgId) => messageThreads.get(msgId),
    setChat: (run, chat) => {
      runChats.set(run, chat);
    },
    setBot: (run, bot) => {
      runBots.set(run, bot);
    },
    setTitle: (run, title) => {
      runTitles.set(run, title);
    },
    setThread: (run, thread, chat) => {
      if (chat) runThreadChats.set(run, chat);
      const prev = runThreads.get(run);
      if (prev === thread) return;
      if (prev !== undefined) rootRuns.delete(run);
      runThreads.set(run, thread);
      while (runThreads.size > MAX_THREAD_CACHE) {
        const oldest = runThreads.keys().next().value;
        if (oldest === undefined) break;
        runThreads.delete(oldest);
        runThreadChats.delete(oldest);
        rootRuns.delete(oldest);
      }
      bumpThreads();
    },
    hasChat: (run) => runChats.has(run),
    forgetRun: (run) => {
      if (subagentRuns.delete(run)) bumpSubagents();
      taskBoundRuns.delete(run);
      runChats.delete(run);
      runTitles.delete(run);
      runReviewContexts.delete(run);
      pendingExternalPageReads.delete(run);
      runThreadChats.delete(run);
      const hadThread = runThreads.delete(run);
      const hadRoot = rootRuns.delete(run);
      runBots.delete(run);
      if (runOrigins.delete(run)) bumpOrigins();
      runActors.delete(run);
      if (hadThread || hadRoot) bumpThreads();
    },
    forgetTitle: (run) => {
      runTitles.delete(run);
    },
    forgetThread: (run) => {
      runThreadChats.delete(run);
      const hadThread = runThreads.delete(run);
      const hadRoot = rootRuns.delete(run);
      if (hadThread || hadRoot) bumpThreads();
    },

    runsIn: (chat) =>
      [...runChats].filter(([, conversation]) => conversation === chat).map(([run]) => run),
    entries: () => [...runChats],
    subagents: () => [...subagentRuns],

    seed: (chat) => {
      seeded.add(chat);
    },
    isSeeded: (chat) => seeded.has(chat),
    unseed: (chat) => {
      seeded.delete(chat);
    },
    forgetConversation: (chat) => {
      seeded.delete(chat);
      let removedThread = false;
      let removedOrigin = false;
      let removedSubagent = false;
      for (const [run, conversation] of runChats) {
        if (conversation === chat) {
          runChats.delete(run);
          if (subagentRuns.delete(run)) removedSubagent = true;
          taskBoundRuns.delete(run);
          runTitles.delete(run);
          runReviewContexts.delete(run);
          pendingExternalPageReads.delete(run);
          runThreadChats.delete(run);
          const hadThread = runThreads.delete(run);
          const hadRoot = rootRuns.delete(run);
          if (hadThread || hadRoot) removedThread = true;
          runBots.delete(run);
          if (runOrigins.delete(run)) removedOrigin = true;
          runActors.delete(run);
        }
      }
      for (const [run, conversation] of runThreadChats) {
        if (conversation === chat) {
          runThreadChats.delete(run);
          const hadThread = runThreads.delete(run);
          const hadRoot = rootRuns.delete(run);
          if (hadThread || hadRoot) removedThread = true;
        }
      }
      for (const [msgId, conversation] of messageChats) {
        if (conversation === chat) {
          messageChats.delete(msgId);
          messageThreads.delete(msgId);
        }
      }
      if (removedThread) bumpThreads();
      if (removedOrigin) bumpOrigins();
      if (removedSubagent) bumpSubagents();
    },
    clear: () => {
      const hadThreads = runThreads.size > 0 || rootRuns.size > 0;
      const hadOrigins = runOrigins.size > 0;
      const hadSubagents = subagentRuns.size > 0;
      runChats.clear();
      runThreads.clear();
      runThreadChats.clear();
      rootRuns.clear();
      messageThreads.clear();
      messageChats.clear();
      runBots.clear();
      runOrigins.clear();
      runActors.clear();
      runTitles.clear();
      runReviewContexts.clear();
      pendingExternalPageReads.clear();
      subagentRuns.clear();
      taskBoundRuns.clear();
      seeded.clear();
      if (hadThreads) bumpThreads();
      if (hadOrigins) bumpOrigins();
      if (hadSubagents) bumpSubagents();
    },
  };
}
