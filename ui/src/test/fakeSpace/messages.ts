//! The Message/Approval/Question slice of the fake Space: state, reset, and commands.

import type { Approval, CommandResultMap, QuestionDecision, QuestionView } from "@/shared/api";
import type { FakeContext } from "./context";
import type { FakeSpace } from "./state";

export function messagesState() {
  return {
    // Sends that settled in the fake Space.
    sendsDone: 0,
    // Runs the Space accepted, in order.
    sends: 0,
    // The approvals the Space lists for the Chat: the ones still waiting.
    approvals: [] as Approval[],
    // The decisions the client sent, in order.
    decisions: [] as { approval: string; allow: boolean; lasting: boolean }[],
    questions: [] as QuestionView[],
    questionDecisions: [] as { question: string; decision: QuestionDecision }[],
    // Commands that race the request's expiry and answer successfully without
    // recording an answer. The expired event arrives separately.
    expiredCommands: [] as string[],
    // Decisions that settled in the fake Space.
    decidesDone: 0,
  };
}

export function resetMessages(space: FakeSpace): void {
  space.sendsDone = 0;
  space.sends = 0;
  space.approvals = [];
  space.decisions = [];
  space.questions = [];
  space.questionDecisions = [];
  space.expiredCommands = [];
  space.decidesDone = 0;
}

export function messagesCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, refuseCommand, recordGroupThread } = ctx;
  switch (name) {
    case "question_decide": {
      const asked = args as { question: string; decision: QuestionDecision };
      space.questionDecisions.push(asked);
      const question = space.questions.find((known) => known.question === asked.question);
      if (space.expiredCommands.includes("question_decide"))
        return {
          question: asked.question,
          run: question?.run ?? "r0",
          user: account.id,
          status: "expired",
        } satisfies CommandResultMap["question_decide"];
      space.questions = space.questions.map((known) =>
        known.question === asked.question ? { ...known, decision: asked.decision } : known,
      );
      emit("neha.question.decided", {
        question: asked.question,
        run: question?.run ?? "r0",
        user: account.id,
        decision: asked.decision,
      });
      return {
        question: asked.question,
        run: question?.run ?? "r0",
        user: account.id,
        decision: asked.decision,
      } satisfies CommandResultMap["question_decide"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
