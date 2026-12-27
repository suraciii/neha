// Persisted read-state client model and first-principles L2/L3 unread fold.
//
// Keeps one authoritative read-state slice inside `ChatState`:
// - `readBaselineSeq`: User's cold-start baseline from the Space.
// - `readSeqs`: effective read cursor per Conversation (`convId`) or Thread
//   (`${convId}/${threadId}`).
// - `manualUnread`: explicit "Mark as unread" markers by scope key.
// - `mentionUnread`: Conversations with an unread `@mention` of the caller.
// - `relevantPreviews`: latest relevant unread Message preview (e.g. a Group
//   Thread reply or `@mention`) so the Roster Group row surfaces what actually
//   updated instead of an unrelated root.
// - `unreadThreads`: per-Group/Board map of relevant unread Threads.
// - `unread`: derived L2 unread boolean per Conversation (Chats, Groups, Boards)
//   so every Roster surface reads one consistent signal.
import type { StoreSetter } from "solid-js";
import type {
  Author,
  Group,
  ReadStateChangeEvent,
  ReadStateListResult,
  UnreadThreadSummary,
} from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import type { ChatState } from "./store";

export function isTabVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState !== "hidden";
}

export function threadScopeKey(conversation: string, thread: string): string {
  return `${conversation}/${thread}`;
}

export function isSoloOwnerGroup(group: Group, accountId: string | null): boolean {
  if (accountId === null) return false;
  if (group.owner !== accountId) return false;
  if (group.everyone !== undefined) return false;
  return !group.members.some(
    (entry) => entry.member.kind === "user" && entry.member.id !== accountId,
  );
}

export function effectiveReadSeq(
  state: Pick<ChatState, "readBaselineSeq" | "readSeqs">,
  conversation: string,
  thread?: string | null,
): string {
  const key = thread ? threadScopeKey(conversation, thread) : conversation;
  const stored = state.readSeqs[key];
  const baseline = state.readBaselineSeq;
  if (stored && baseline) {
    return compareSeq(stored, baseline) >= 0 ? stored : baseline;
  }
  return stored ?? baseline ?? "0";
}

export function maxSeq(a: string | undefined, b: string | undefined): string {
  if (!a) return b ?? "0";
  if (!b) return a;
  return compareSeq(a, b) >= 0 ? a : b;
}

function recomputeGroupUnread(draft: ChatState, conversation: string): void {
  const hasThreads = Object.keys(draft.unreadThreads[conversation] ?? {}).length > 0;
  const hasManual = draft.manualUnread[conversation] === true;
  const hasMain = draft.mainUnread[conversation] === true;
  draft.unread[conversation] = hasManual || hasMain || hasThreads;
  if (!hasThreads && !hasMain) {
    delete draft.mentionUnread[conversation];
    delete draft.relevantPreviews[conversation];
  } else if (!hasMain && hasThreads) {
    const threads = Object.values(draft.unreadThreads[conversation] ?? {});
    draft.mentionUnread[conversation] = threads.some((item) => item.has_mention);
    threads.sort((left, right) => compareSeq(right.latest_seq, left.latest_seq));
    const newest = threads[0];
    if (newest) {
      draft.relevantPreviews[conversation] = {
        author: newest.latest_author,
        text: newest.latest_preview,
        file: newest.latest_file,
        card: newest.latest_card,
        at: newest.latest_at,
        seq: newest.latest_seq,
      };
    }
  }
}

/** Hydrates client read state from `read_state_list`, preserving newer optimistic local marks. */
export function applyReadStateSnapshot(
  setChatState: StoreSetter<ChatState>,
  snapshot: ReadStateListResult,
): void {
  setChatState((draft) => {
    draft.readBaselineSeq = maxSeq(draft.readBaselineSeq ?? undefined, snapshot.baseline_seq);
    const nextUnreadThreads: Record<string, Record<string, UnreadThreadSummary>> = {};
    for (const threadMark of snapshot.threads) {
      const key = threadScopeKey(threadMark.conversation, threadMark.thread);
      draft.readSeqs[key] = maxSeq(draft.readSeqs[key], threadMark.read_seq);
      if (threadMark.manual_unread) draft.manualUnread[key] = true;
      else delete draft.manualUnread[key];
    }
    for (const conv of snapshot.conversations) {
      const localSeq = draft.readSeqs[conv.conversation];
      const mergedSeq = maxSeq(localSeq, conv.read_seq);
      draft.readSeqs[conv.conversation] = mergedSeq;
      if (conv.manual_unread) draft.manualUnread[conv.conversation] = true;
      else delete draft.manualUnread[conv.conversation];

      const threadsMap: Record<string, UnreadThreadSummary> = {};
      for (const item of conv.unread_threads ?? []) {
        const key = threadScopeKey(conv.conversation, item.thread);
        const effThreadSeq = maxSeq(draft.readSeqs[key], item.read_seq);
        draft.readSeqs[key] = effThreadSeq;
        // Skip threads we already optimistically read past locally.
        if (compareSeq(item.latest_seq, effThreadSeq) <= 0 && draft.manualUnread[key] !== true) {
          continue;
        }
        threadsMap[item.thread] = item;
      }
      if (Object.keys(threadsMap).length > 0) {
        nextUnreadThreads[conv.conversation] = threadsMap;
      }
      const mainSeq =
        conv.latest_main_unread_seq ??
        (Object.keys(threadsMap).length === 0 ? conv.latest_relevant_preview?.seq : undefined);
      if (mainSeq !== undefined) {
        draft.latestMainSeqs[conv.conversation] = maxSeq(
          draft.latestMainSeqs[conv.conversation],
          mainSeq,
        );
      }
      const locallyAdvancedPastMain =
        localSeq !== undefined &&
        compareSeq(localSeq, conv.read_seq) > 0 &&
        (mainSeq === undefined || compareSeq(localSeq, mainSeq) >= 0);
      const serverMainUnread = conv.has_main_unread;
      if (serverMainUnread && !locallyAdvancedPastMain) {
        draft.mainUnread[conv.conversation] = true;
        if (mainSeq !== undefined) {
          draft.mainUnreadSeq[conv.conversation] = maxSeq(
            draft.mainUnreadSeq[conv.conversation],
            mainSeq,
          );
        }
      } else if (!serverMainUnread || locallyAdvancedPastMain) {
        delete draft.mainUnread[conv.conversation];
        delete draft.mainUnreadSeq[conv.conversation];
      }
      if (conv.has_mention && !locallyAdvancedPastMain) {
        draft.mentionUnread[conv.conversation] = true;
      } else if (!Object.values(threadsMap).some((item) => item.has_mention)) {
        delete draft.mentionUnread[conv.conversation];
      }
      if (conv.latest_relevant_preview && !locallyAdvancedPastMain) {
        draft.relevantPreviews[conv.conversation] = conv.latest_relevant_preview;
      }
      if (Object.keys(threadsMap).length > 0) {
        draft.unreadThreads[conv.conversation] = threadsMap;
      } else {
        delete draft.unreadThreads[conv.conversation];
      }
      recomputeGroupUnread(draft, conv.conversation);
    }
    // Keep any live-accumulated unread threads for conversations not yet listed
    // only if the snapshot did not report that conversation.
    const listed = new Set(snapshot.conversations.map((item) => item.conversation));
    for (const convId of Object.keys(draft.unreadThreads)) {
      if (!listed.has(convId) && !nextUnreadThreads[convId]) {
        recomputeGroupUnread(draft, convId);
      }
    }
  });
}

/** Applies a cross-device `read_state_changed` frame from another session of this Account. */
export function applyRemoteReadStateChange(
  setChatState: StoreSetter<ChatState>,
  change: ReadStateChangeEvent,
): void {
  setChatState((draft) => {
    const key = change.thread
      ? threadScopeKey(change.conversation, change.thread)
      : change.conversation;
    const prevRead = draft.readSeqs[key] ?? draft.readBaselineSeq ?? "0";
    draft.readSeqs[key] = maxSeq(draft.readSeqs[key], change.read_seq);
    if (change.manual_unread) {
      draft.manualUnread[key] = true;
    } else {
      delete draft.manualUnread[key];
    }
    if (change.thread) {
      const groupThreads = draft.unreadThreads[change.conversation];
      const existing = groupThreads?.[change.thread];
      if (
        groupThreads &&
        existing &&
        !change.manual_unread &&
        compareSeq(existing.latest_seq, draft.readSeqs[key]) <= 0
      ) {
        delete groupThreads[change.thread];
        if (Object.keys(groupThreads).length === 0) {
          delete draft.unreadThreads[change.conversation];
        }
      }
    } else if (!change.manual_unread) {
      const readAdvanced = change.read_seq !== "0" && compareSeq(change.read_seq, prevRead) > 0;
      const mainSeq = draft.mainUnreadSeq[change.conversation];
      const caughtUpToMain = mainSeq === undefined || compareSeq(mainSeq, draft.readSeqs[key]) <= 0;
      if (readAdvanced && caughtUpToMain) {
        delete draft.mainUnread[change.conversation];
        delete draft.mainUnreadSeq[change.conversation];
        const hasThreadMention = Object.values(draft.unreadThreads[change.conversation] ?? {}).some(
          (item) => item.has_mention,
        );
        if (!hasThreadMention) delete draft.mentionUnread[change.conversation];
      }
    }
    recomputeGroupUnread(draft, change.conversation);
  });
}

/** Optimistically marks one Conversation main stream read locally. */
export function applyLocalConversationRead(
  setChatState: StoreSetter<ChatState>,
  conversation: string,
  seq?: string | null,
): void {
  setChatState((draft) => {
    if (seq) {
      draft.readSeqs[conversation] = maxSeq(draft.readSeqs[conversation], seq);
    }
    delete draft.manualUnread[conversation];
    delete draft.mainUnread[conversation];
    delete draft.mainUnreadSeq[conversation];
    recomputeGroupUnread(draft, conversation);
  });
}

/** Optimistically marks one Thread read locally without touching other Threads or the main stream. */
export function applyLocalThreadRead(
  setChatState: StoreSetter<ChatState>,
  conversation: string,
  thread: string,
  seq?: string | null,
): void {
  setChatState((draft) => {
    const key = threadScopeKey(conversation, thread);
    if (seq) {
      draft.readSeqs[key] = maxSeq(draft.readSeqs[key], seq);
    }
    delete draft.manualUnread[key];
    if (draft.unreadThreads[conversation]) {
      delete draft.unreadThreads[conversation][thread];
      if (Object.keys(draft.unreadThreads[conversation]).length === 0) {
        delete draft.unreadThreads[conversation];
      }
    }
    recomputeGroupUnread(draft, conversation);
  });
}

/** Optimistically marks all Threads in one Conversation read locally. */
export function applyLocalAllThreadsRead(
  setChatState: StoreSetter<ChatState>,
  conversation: string,
): void {
  setChatState((draft) => {
    const map = draft.unreadThreads[conversation];
    if (map) {
      for (const item of Object.values(map)) {
        const key = threadScopeKey(conversation, item.thread);
        draft.readSeqs[key] = maxSeq(draft.readSeqs[key], item.latest_seq);
        delete draft.manualUnread[key];
      }
      delete draft.unreadThreads[conversation];
    }
    recomputeGroupUnread(draft, conversation);
  });
}

/** Optimistically toggles the manual-unread flag on one Conversation. */
export function applyLocalManualUnread(
  setChatState: StoreSetter<ChatState>,
  conversation: string,
  unread: boolean,
): void {
  setChatState((draft) => {
    if (unread) draft.manualUnread[conversation] = true;
    else delete draft.manualUnread[conversation];
    recomputeGroupUnread(draft, conversation);
  });
}

export interface LiveUnreadMessageInput {
  conversation: string;
  isGroup: boolean;
  soloOwnerGroup: boolean;
  isThreadReply: boolean;
  threadId?: string;
  rootPreview?: string;
  replyCount?: number;
  participatesInThread: boolean;
  mentionedSelf: boolean;
  actingSelf: boolean;
  author: Author;
  text: string;
  file: boolean;
  card: boolean;
  at: string;
  seq: string;
  viewingMain: boolean;
  viewingThread: boolean;
}

/**
 * Applies the first-principles L2/L3 unread rules for a live incoming visible
 * non-self Message:
 * - 1:1 Chat (not actively viewed): L2 unread.
 * - Group/Board Thread reply (not actively viewed): L2 unread if solo-owner
 *   Group, caller participates in the Thread, `@mentioned`, or `actingSelf`.
 * - Group main root (not actively viewed): L2 unread if solo-owner Group,
 *   `@mentioned`, or `actingSelf`; shared Group non-mention roots stay L3 quiet.
 */
export function applyLiveMessageUnread(
  setChatState: StoreSetter<ChatState>,
  input: LiveUnreadMessageInput,
): void {
  if (!input.isGroup) {
    if (input.viewingMain) return;
    setChatState((draft) => {
      draft.mainUnread[input.conversation] = true;
      if (input.seq && input.seq !== "optimistic") {
        draft.mainUnreadSeq[input.conversation] = maxSeq(
          draft.mainUnreadSeq[input.conversation],
          input.seq,
        );
      }
      draft.unread[input.conversation] = true;
    });
    return;
  }
  if (input.isThreadReply && input.threadId) {
    if (input.viewingThread) return;
    const relevant =
      input.soloOwnerGroup || input.participatesInThread || input.mentionedSelf || input.actingSelf;
    if (!relevant) return;
    const threadId = input.threadId;
    setChatState((draft) => {
      const existingMap = draft.unreadThreads[input.conversation] ?? {};
      const existing = existingMap[threadId];
      const readSeq = effectiveReadSeq(draft, input.conversation, threadId);
      const nextSummary: UnreadThreadSummary = {
        thread: threadId,
        root_preview: existing?.root_preview || input.rootPreview || "",
        reply_count: Math.max((existing?.reply_count ?? 0) + 1, input.replyCount ?? 1),
        read_seq: existing?.read_seq ?? readSeq,
        latest_seq: input.seq,
        latest_at: input.at,
        latest_author: input.author,
        latest_preview: input.text,
        latest_file: input.file,
        latest_card: input.card,
        has_mention: (existing?.has_mention ?? false) || input.mentionedSelf,
      };
      draft.unreadThreads[input.conversation] = {
        ...existingMap,
        [threadId]: nextSummary,
      };
      if (input.mentionedSelf) draft.mentionUnread[input.conversation] = true;
      draft.relevantPreviews[input.conversation] = {
        author: input.author,
        text: input.text,
        file: input.file,
        card: input.card,
        at: input.at,
        seq: input.seq,
      };
      recomputeGroupUnread(draft, input.conversation);
    });
    return;
  }
  // Group main stream root Message
  if (input.viewingMain) return;
  const relevant = input.soloOwnerGroup || input.mentionedSelf || input.actingSelf;
  if (!relevant) return;
  setChatState((draft) => {
    draft.mainUnread[input.conversation] = true;
    if (input.seq && input.seq !== "optimistic") {
      draft.mainUnreadSeq[input.conversation] = maxSeq(
        draft.mainUnreadSeq[input.conversation],
        input.seq,
      );
    }
    if (input.mentionedSelf) draft.mentionUnread[input.conversation] = true;
    draft.relevantPreviews[input.conversation] = {
      author: input.author,
      text: input.text,
      file: input.file,
      card: input.card,
      at: input.at,
      seq: input.seq,
    };
    recomputeGroupUnread(draft, input.conversation);
  });
}
