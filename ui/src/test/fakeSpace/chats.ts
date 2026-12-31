//! The Chat slice of the fake Space: its state, reset, and read/search commands.

import type { Chat, ChatStatus, Message, RunWait, SearchResults } from "@/shared/api";
import { defaultChat } from "./fixtures";
import type { FakeSpace } from "./state";

export function chatsState(initialChat: Chat = defaultChat()) {
  return {
    runConversations: {} as Record<string, string>,
    runBots: {} as Record<string, string>,
    messages: [] as Message[],
    otherMessages: [] as Message[],
    // What a `search` command answers, by the words the surface sent. The
    // command's own matching and grouping belong to the Space and are tested
    // there; the client surface is tested against the answer it is given.
    searchAnswers: {} as Record<string, SearchResults>,
    // What a `search` with a `before` cursor answers, by the words sent.
    searchOlderAnswers: {} as Record<string, SearchResults>,
    // Every `search` command the client sent, with its arguments as they arrived.
    searches: [] as Record<string, unknown>[],
    // A search can be held open, so a test can read the loading state.
    searchDelay: null as null | (() => Promise<void>),
    chats: [initialChat] as Chat[],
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
    controlRequestReply: null as null | {
      status: "taking_control" | "declined" | "stale_request" | "already_resolved";
      run_status?: string;
      waiting?: RunWait | null;
    },
    // A takeover answer can be held open while the Computer's grant changes.
    controlRequestDelay: null as null | (() => Promise<void>),
    chatDelay: null as null | ((chatId: string) => Promise<void>),
  };
}

export function resetChats(space: FakeSpace): void {
  space.messages = [];
  space.otherMessages = [];
  space.searchAnswers = {};
  space.searchOlderAnswers = {};
  space.searches = [];
  space.searchDelay = null;
  space.chats = [space.chat];
  space.runConversations = {};
  space.runBots = {};
  space.statuses = {};
  space.activeRuns = {};
  space.waiting = {};
  space.takeovers = [];
  space.controlRequestReply = null;
  space.controlRequestDelay = null;
  space.chatDelay = null;
}
