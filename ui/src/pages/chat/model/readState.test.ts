import { createStore, flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { Group, ReadStateListResult } from "@/shared/api";
import {
  applyLiveMessageUnread,
  applyLocalAllThreadsRead,
  applyLocalConversationRead,
  applyLocalManualUnread,
  applyLocalThreadRead,
  applyReadStateSnapshot,
  applyRemoteReadStateChange,
  effectiveReadSeq,
} from "./readState";
import { type ChatState, emptyChatState } from "./store";

const soloGroup: Group = {
  id: "g-solo",
  name: "Solo",
  owner: "u1",
  created: "2026-01-01T00:00:00Z",
  members: [
    { member: { kind: "user", id: "u1" }, role: "manage" },
    { member: { kind: "bot", id: "b1" }, role: "post" },
  ],
  status: "idle",
  active_runs: [],
};

const sharedGroup: Group = {
  id: "g-shared",
  name: "Team",
  owner: "u1",
  created: "2026-01-01T00:00:00Z",
  members: [
    { member: { kind: "user", id: "u1" }, role: "manage" },
    { member: { kind: "user", id: "u2" }, role: "post" },
    { member: { kind: "bot", id: "b1" }, role: "post" },
  ],
  status: "idle",
  active_runs: [],
};

describe("readState store fold", () => {
  it("hydrates snapshot, clears Group main stream without clearing unread Threads, and clears on Thread read", () => {
    const [state, setState] = createStore({
      ...emptyChatState(),
      groups: [soloGroup, sharedGroup],
    });
    const snapshot: ReadStateListResult = {
      baseline_seq: "10",
      conversations: [
        {
          conversation: "g-shared",
          read_seq: "10",
          manual_unread: false,
          has_unread: true,
          has_main_unread: true,
          has_mention: true,
          latest_relevant_preview: {
            author: { kind: "bot", id: "b1" },
            text: "Thread reply ready",
            file: false,
            card: false,
            at: "2026-01-01T00:02:00Z",
            seq: "15",
          },
          unread_threads: [
            {
              thread: "t1",
              root_preview: "Design review",
              reply_count: 2,
              read_seq: "10",
              latest_seq: "15",
              latest_at: "2026-01-01T00:02:00Z",
              latest_author: { kind: "bot", id: "b1" },
              latest_preview: "Thread reply ready",
              latest_file: false,
              latest_card: false,
              has_mention: true,
            },
          ],
        },
      ],
      threads: [{ conversation: "g-shared", thread: "t1", read_seq: "10", manual_unread: false }],
    };

    flush(() => applyReadStateSnapshot(setState, snapshot));
    expect(state.readBaselineSeq).toBe("10");
    expect(state.unread["g-shared"]).toBe(true);
    expect(state.mainUnread["g-shared"]).toBe(true);
    expect(state.mentionUnread["g-shared"]).toBe(true);
    expect(state.unreadThreads["g-shared"]?.t1?.latest_preview).toBe("Thread reply ready");
    expect(effectiveReadSeq(state, "g-shared", "t1")).toBe("10");

    // Entering the Group clears main stream but keeps the unread Thread and Group dot!
    flush(() => applyLocalConversationRead(setState, "g-shared", "15"));
    expect(state.mainUnread["g-shared"]).toBeUndefined();
    expect(state.unreadThreads["g-shared"]?.t1).toBeDefined();
    expect(state.unread["g-shared"]).toBe(true);

    // Opening and reading the Thread clears both the Thread and the Group dot.
    flush(() => applyLocalThreadRead(setState, "g-shared", "t1", "15"));
    expect(state.unreadThreads["g-shared"]).toBeUndefined();
    expect(Boolean(state.unread["g-shared"])).toBe(false);
    expect(state.mentionUnread["g-shared"]).toBeUndefined();
  });

  it("folds live messages by L2/L3 relevance and syncs remote ReadStateChanged frames", () => {
    const [state, setState] = createStore({
      ...emptyChatState(),
      groups: [soloGroup, sharedGroup],
    });

    // Shared Group ambient root without @mention stays L3 quiet.
    flush(() =>
      applyLiveMessageUnread(setState, {
        conversation: "g-shared",
        isGroup: true,
        soloOwnerGroup: false,
        isThreadReply: false,
        participatesInThread: false,
        mentionedSelf: false,
        actingSelf: false,
        author: { kind: "user", id: "u2" },
        text: "fyi everyone",
        file: false,
        card: false,
        at: "2026-01-01T00:05:00Z",
        seq: "20",
        viewingMain: false,
        viewingThread: false,
      }),
    );
    expect(Boolean(state.unread["g-shared"])).toBe(false);

    // Shared Group @mention marks L2 unread + mentionUnread.
    flush(() =>
      applyLiveMessageUnread(setState, {
        conversation: "g-shared",
        isGroup: true,
        soloOwnerGroup: false,
        isThreadReply: false,
        participatesInThread: false,
        mentionedSelf: true,
        actingSelf: false,
        author: { kind: "user", id: "u2" },
        text: "@u1 please review",
        file: false,
        card: false,
        at: "2026-01-01T00:06:00Z",
        seq: "21",
        viewingMain: false,
        viewingThread: false,
      }),
    );
    expect(state.unread["g-shared"]).toBe(true);
    expect(state.mentionUnread["g-shared"]).toBe(true);

    // Participated Thread reply while viewing Group main stream (thread not open) marks Thread unread.
    flush(() =>
      applyLiveMessageUnread(setState, {
        conversation: "g-shared",
        isGroup: true,
        soloOwnerGroup: false,
        isThreadReply: true,
        threadId: "t2",
        rootPreview: "Release checklist",
        participatesInThread: true,
        mentionedSelf: false,
        actingSelf: false,
        author: { kind: "bot", id: "b1" },
        text: "Done in thread",
        file: false,
        card: false,
        at: "2026-01-01T00:07:00Z",
        seq: "22",
        viewingMain: true,
        viewingThread: false,
      }),
    );
    expect(state.unreadThreads["g-shared"]?.t2?.latest_preview).toBe("Done in thread");

    // Cross-device ReadStateChanged clears the Thread when another session reads it.
    flush(() =>
      applyRemoteReadStateChange(setState, {
        conversation: "g-shared",
        thread: "t2",
        read_seq: "22",
        manual_unread: false,
      }),
    );
    expect(state.unreadThreads["g-shared"]).toBeUndefined();

    // Clearing manual_unread without advancing read_seq does not wipe real mainUnread.
    flush(() => {
      applyLocalManualUnread(setState, "g-shared", true);
      applyRemoteReadStateChange(setState, {
        conversation: "g-shared",
        read_seq: "10",
        manual_unread: false,
      });
    });
    expect(state.manualUnread["g-shared"]).toBeUndefined();
    expect(state.mainUnread["g-shared"]).toBe(true);

    // Manual unread + mark all threads read helpers work cleanly.
    flush(() => applyLocalManualUnread(setState, "g-solo", true));
    expect(state.unread["g-solo"]).toBe(true);
    flush(() => applyLocalManualUnread(setState, "g-solo", false));
    expect(Boolean(state.unread["g-solo"])).toBe(false);

    flush(() =>
      applyLiveMessageUnread(setState, {
        conversation: "g-solo",
        isGroup: true,
        soloOwnerGroup: true,
        isThreadReply: true,
        threadId: "t3",
        participatesInThread: true,
        mentionedSelf: false,
        actingSelf: false,
        author: { kind: "bot", id: "b1" },
        text: "Subtask done",
        file: false,
        card: false,
        at: "2026-01-01T00:08:00Z",
        seq: "25",
        viewingMain: false,
        viewingThread: false,
      }),
    );
    expect(state.unreadThreads["g-solo"]?.t3).toBeDefined();
    flush(() => applyLocalAllThreadsRead(setState, "g-solo"));
    expect(state.unreadThreads["g-solo"]).toBeUndefined();
    expect(Boolean(state.unread["g-solo"])).toBe(false);
  });

  it("separates main-stream unread seq from newer Thread replies across snapshot and remote sync", () => {
    const [state, setState] = createStore<ChatState>({
      ...emptyChatState(),
      groups: [sharedGroup],
      readSeqs: { "g-shared": "15" },
    });

    // Main-stream unread was at seq 15, while a newer Thread reply is at seq 25.
    // Because local readSeq is already 15, mainUnread stays cleared while the
    // unread Thread at seq 25 remains unread.
    const snapshot: ReadStateListResult = {
      baseline_seq: "10",
      conversations: [
        {
          conversation: "g-shared",
          read_seq: "10",
          manual_unread: false,
          has_unread: true,
          has_main_unread: true,
          latest_main_unread_seq: "15",
          has_mention: true,
          latest_relevant_preview: {
            author: { kind: "bot", id: "b1" },
            text: "Newer thread reply",
            file: false,
            card: false,
            at: "2026-01-01T00:05:00Z",
            seq: "25",
          },
          unread_threads: [
            {
              thread: "t1",
              root_preview: "Design review",
              reply_count: 3,
              read_seq: "10",
              latest_seq: "25",
              latest_at: "2026-01-01T00:05:00Z",
              latest_author: { kind: "bot", id: "b1" },
              latest_preview: "Newer thread reply",
              latest_file: false,
              latest_card: false,
              has_mention: false,
            },
          ],
        },
      ],
      threads: [],
    };
    flush(() => applyReadStateSnapshot(setState, snapshot));
    expect(state.mainUnread["g-shared"]).toBeUndefined();
    expect(state.mainUnreadSeq["g-shared"]).toBeUndefined();
    expect(state.unreadThreads["g-shared"]?.t1?.latest_seq).toBe("25");
    expect(state.unread["g-shared"]).toBe(true);

    // Live main-stream @mention at seq 30 sets mainUnreadSeq=30; a newer live
    // Thread reply at seq 40 updates relevantPreviews to 40 WITHOUT touching
    // mainUnreadSeq. A remote read_mark(seq=30) must then clear mainUnread!
    flush(() => {
      applyLiveMessageUnread(setState, {
        conversation: "g-shared",
        isGroup: true,
        soloOwnerGroup: false,
        isThreadReply: false,
        participatesInThread: false,
        mentionedSelf: true,
        actingSelf: false,
        author: { kind: "user", id: "u2" },
        text: "@u1 main mention",
        file: false,
        card: false,
        at: "2026-01-01T00:06:00Z",
        seq: "30",
        viewingMain: false,
        viewingThread: false,
      });
      applyLiveMessageUnread(setState, {
        conversation: "g-shared",
        isGroup: true,
        soloOwnerGroup: false,
        isThreadReply: true,
        threadId: "t1",
        participatesInThread: true,
        mentionedSelf: false,
        actingSelf: false,
        author: { kind: "bot", id: "b1" },
        text: "thread reply at 40",
        file: false,
        card: false,
        at: "2026-01-01T00:07:00Z",
        seq: "40",
        viewingMain: false,
        viewingThread: false,
      });
    });
    expect(state.mainUnread["g-shared"]).toBe(true);
    expect(state.mainUnreadSeq["g-shared"]).toBe("30");
    expect(state.relevantPreviews["g-shared"]?.seq).toBe("40");

    flush(() =>
      applyRemoteReadStateChange(setState, {
        conversation: "g-shared",
        read_seq: "30",
        manual_unread: false,
      }),
    );
    expect(state.mainUnread["g-shared"]).toBeUndefined();
    expect(state.mainUnreadSeq["g-shared"]).toBeUndefined();
    expect(state.unreadThreads["g-shared"]?.t1?.latest_seq).toBe("40");
    expect(state.unread["g-shared"]).toBe(true);
  });
});
