import { describe, expect, it } from "vitest";
import type { Approval, QuestionView } from "@/shared/api";
import {
  answerApproval,
  type ChatSetter,
  type ChatState,
  emptyChatState,
  forgetRunAttention,
  rememberApprovalSeqs,
  showApproval,
} from "./store";

const card = (): Approval =>
  ({
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi",
    reason: "first_use_local",
    seq: "9",
  }) as Approval;

function state(): { value: ChatState; set: ChatSetter } {
  const value = emptyChatState();
  const set = ((update: (draft: ChatState) => void) => update(value)) as ChatSetter;
  return { value, set };
}

describe("approval request cursors", () => {
  it("keeps the request cursor when the card takes a later event cursor", () => {
    const chat = state();
    showApproval(chat.set, card());
    expect(chat.value.approvalSeqs.a1).toBe("9");

    // The card's own seq moves to the decision event for stale-event
    // arbitration; the placement cursor stays at the request.
    answerApproval(chat.set, "a1", true, "20");
    expect(chat.value.approvals[0]?.seq).toBe("20");
    expect(chat.value.approvalSeqs.a1).toBe("9");
  });

  it("fills a request cursor from a read without replacing a known one", () => {
    const chat = state();
    rememberApprovalSeqs(chat.set, [card()]);
    rememberApprovalSeqs(chat.set, [{ ...card(), seq: "30" }]);
    expect(chat.value.approvalSeqs.a1).toBe("9");
  });
});

describe("forgetting one Run's attention", () => {
  it("clears the approvals of the Subagent Runs a stop cascaded", () => {
    const { value, set } = state();
    const make = (approval: string, run: string): Approval =>
      ({ ...card(), approval, run, seq: approval }) as Approval;
    value.pending.a2 = make("a2", "sub2");
    value.pending.a3 = make("a3", "unrelated");
    value.approvals = [make("a2", "sub2"), make("a3", "unrelated")];
    forgetRunAttention(set, "main", ["sub2"]);
    expect(value.pending.a2).toBeUndefined();
    expect(value.pending.a3).toBeDefined();
    expect(value.approvals.map((entry) => entry.approval)).toEqual(["a3"]);
  });

  it("closes a cascaded Subagent's open Question and clears its attention", () => {
    const { value, set } = state();
    const question = (id: string, run: string): QuestionView =>
      ({
        question: id,
        run,
        chat: "h1",
        bot: "b1",
        acting: "u1",
        expired: false,
        closed: false,
        decision: null,
      }) as QuestionView;
    value.questions.q2 = question("q2", "sub2");
    value.questions.q3 = question("q3", "unrelated");
    value.attention.questions.q2 = "h1";
    value.attention.questions.q3 = "h1";
    forgetRunAttention(set, "main", ["sub2"]);
    expect(value.questions.q2?.closed).toBe(true);
    expect(value.questions.q3?.closed).toBe(false);
    expect(value.attention.questions.q2).toBeUndefined();
    expect(value.attention.questions.q3).toBe("h1");
  });

  it("clears hydrated undecided approvals whose decided field is null when their Run ends", () => {
    const { value, set } = state();
    const hydrated = (approval: string, run: string, decided: boolean | null): Approval =>
      ({ ...card(), approval, run, decided, seq: approval }) as Approval;
    value.approvals = [
      hydrated("a-wait", "r1", null),
      hydrated("a-done", "r1", true),
      hydrated("a-other", "r2", null),
    ];
    value.groupApprovals.g1 = [hydrated("g-wait", "r1", null), hydrated("g-done", "r1", false)];
    value.attention.approvals["a-wait"] = "h1";
    value.attention.approvals["g-wait"] = "g1";
    forgetRunAttention(set, "r1");
    expect(value.approvals.map((entry) => entry.approval)).toEqual(["a-done", "a-other"]);
    expect(value.groupApprovals.g1.map((entry) => entry.approval)).toEqual(["g-done"]);
    expect(value.attention.approvals["a-wait"]).toBeUndefined();
    expect(value.attention.approvals["g-wait"]).toBeUndefined();
  });
});
