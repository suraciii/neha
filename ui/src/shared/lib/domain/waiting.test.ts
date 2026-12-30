import { describe, expect, it } from "vitest";
import type { AttentionEntry } from "@/shared/api";
import {
  compareWaitingEntries,
  groupWaitingForMe,
  WAITING_KIND_KEYS,
  waitingPriority,
} from "./waiting";

function entry(kind: AttentionEntry["kind"], id: string, conversation = "g1"): AttentionEntry {
  const base = {
    conversation: null,
    conversationId: conversation,
    bot: "b1",
    botName: "Scout",
    detail: id,
    waitingOn: "u1",
  };
  switch (kind) {
    case "question":
      return {
        ...base,
        kind,
        question: {
          question: id,
          answer: null,
          message: `m-${id}`,
          run: `r-${id}`,
          chat: conversation,
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "c",
          input: { text: id },
          decision: null,
          expired: false,
          expires_at: null,
          closed: false,
          seq: "1",
        },
      };
    case "approval":
      return {
        ...base,
        kind,
        approval: {
          approval: id,
          conversation,
          bot: "b1",
          tool: "shell",
          summary: id,
          cautions: [],
          waiting_on: "u1",
          decided: null,
          can_answer: true,
          direct: true,
        },
      };
    case "credential":
      return {
        ...base,
        kind,
        request: {
          request: id,
          run: `r-${id}`,
          chat: conversation,
          bot: "b1",
          kind: "secret",
          name: id,
          label: id,
          purpose: id,
          saved: false,
          declined: false,
        },
      };
    case "control_request":
      return {
        ...base,
        kind,
        run: id,
        wait: { reason: "control_request", text: id, request: id, answer: null },
      };
  }
}

describe("waiting projection", () => {
  it("orders Question, Approval, credential, then control request, earliest first", () => {
    const entries = [
      entry("control_request", "z-control"),
      entry("approval", "b-approval"),
      entry("credential", "c-credential"),
      entry("question", "q-question"),
      entry("approval", "a-approval"),
    ];
    expect(entries.map((known) => waitingPriority(known.kind))).toEqual([3, 1, 2, 0, 1]);
    expect([...entries].sort(compareWaitingEntries).map((known) => known.detail)).toEqual([
      "q-question",
      "a-approval",
      "b-approval",
      "c-credential",
      "z-control",
    ]);
    expect(WAITING_KIND_KEYS.question).toBe("group.waiting.question");
  });

  it("keeps one Group's L1 entries and picks its highest-priority target", () => {
    const entries = [
      entry("approval", "a1"),
      entry("question", "q1"),
      entry("credential", "v1", "g2"),
    ];
    const waiting = groupWaitingForMe("g1", entries);
    expect(waiting?.count).toBe(2);
    expect(waiting?.primaryKind).toBe("question");
    expect(waiting?.targetEntry.detail).toBe("q1");
    expect(waiting?.entries.map((known) => known.detail)).toEqual(["q1", "a1"]);
    expect(groupWaitingForMe("g2", entries)?.targetEntry.detail).toBe("v1");
    expect(groupWaitingForMe("g3", entries)).toBeNull();
    expect(groupWaitingForMe(null, entries)).toBeNull();
  });
});
