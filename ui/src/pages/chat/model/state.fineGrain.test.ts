import { createMemo, createRoot, createStore, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { QuestionView, RecordEvent } from "@/shared/api";
import { handleRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import {
  type ChatSetter,
  type ChatState,
  decideQuestion,
  emptyChatState,
  expireQuestion,
  showQuestion,
} from "./store";

function question(id: string): QuestionView {
  return {
    question: id,
    answer: null,
    message: `m-${id}`,
    run: "r1",
    chat: "h1",
    bot: "b1",
    acting: "u1",
    step: 0,
    index: 0,
    call: "call1",
    input: { text: "Choose one" },
    decision: null,
    expired: false,
    closed: false,
    expires_at: null,
    seq: "1",
  } as QuestionView;
}

describe("fine-grained Question state", () => {
  it("updates only the Question key an event names", () => {
    const [state, setState] = createStore<ChatState>(emptyChatState());
    const runs = { q1: 0, q2: 0 };
    let q1Decision: () => string | null = () => null;
    let q2: () => QuestionView | undefined = () => undefined;
    let tableSize: () => number = () => 0;
    const dispose = createRoot((end) => {
      q1Decision = createMemo(() => {
        runs.q1 += 1;
        return state.questions.q1?.decision?.kind ?? null;
      });
      q2 = createMemo(() => {
        runs.q2 += 1;
        return state.questions.q2;
      });
      tableSize = createMemo(() => Object.values(state.questions).length);
      return end;
    });
    const setChat = setState as unknown as ChatSetter;
    q1Decision();
    q2();
    expect(tableSize()).toBe(0);
    expect(runs).toEqual({ q1: 1, q2: 1 });

    showQuestion(setChat, question("q1"));
    flush();
    expect(state.questions.q1?.question).toBe("q1");
    expect(tableSize()).toBe(1);
    expect(runs).toEqual({ q1: 2, q2: 1 });

    decideQuestion(setChat, "q1", { kind: "answered", text: "One" }, "2");
    flush();
    expect(q1Decision()).toBe("answered");
    expect(runs).toEqual({ q1: 3, q2: 1 });

    expireQuestion(setChat, "q1", "3");
    flush();
    expect(state.questions.q1?.expired).toBe(true);
    expect(runs).toEqual({ q1: 4, q2: 1 });

    showQuestion(setChat, question("q2"));
    flush();
    expect(tableSize()).toBe(2);
    expect(runs).toEqual({ q1: 4, q2: 2 });
    expect(q2()?.question).toBe("q2");
    dispose();
  });
});

describe("fine-grained Approval decisions", () => {
  it("records a decision under its own approval without replacing the table", () => {
    const [state, setState] = createStore<ChatState>({
      ...emptyChatState(),
      approvalDecisions: {
        a1: { decided: true },
        a2: { decided: false },
      },
    });
    const runs = { a1: 0, a2: 0 };
    let a1: () => boolean | undefined = () => undefined;
    let a2: () => boolean | undefined = () => undefined;
    const dispose = createRoot((end) => {
      a1 = createMemo(() => {
        runs.a1 += 1;
        return state.approvalDecisions.a1?.decided;
      });
      a2 = createMemo(() => {
        runs.a2 += 1;
        return state.approvalDecisions.a2?.decided;
      });
      return end;
    });
    a1();
    a2();
    expect(runs).toEqual({ a1: 1, a2: 1 });

    const host = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      standingWork: { applyEvent: () => false },
      groupEvents: {},
      chat: state,
      setChatState: (update: (draft: ChatState) => void) => setState(update),
      forgetAnswerable: vi.fn(),
      rememberAnswerable: vi.fn(),
    } as unknown as RecordHost;
    handleRecordEvent(host, {
      seq: "5",
      kind: "neha.approval.decided",
      version: 1,
      at: "2026-01-01T00:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { approval: "a2", allow: true, lasting: false, user: "u1", rule: null },
    } as unknown as RecordEvent);
    flush();

    expect(a2()).toBe(true);
    expect(runs).toEqual({ a1: 1, a2: 2 });
    dispose();
  });
});
