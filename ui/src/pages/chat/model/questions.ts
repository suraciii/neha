// Question Cards and their Space-recorded outcomes. The record owns expiry;
// this page never starts a timer of its own.

import type { QuestionDecision, QuestionView, RecordEvent } from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import type { QuestionDecisionView } from "@/widgets/answer-cards";

export function questionRequested(event: RecordEvent): QuestionView | null {
  if (event.kind !== "neha.question.requested") return null;
  const data = event.data;
  return {
    question: data.question,
    answer: null,
    message: data.message,
    run: data.run,
    chat: data.chat,
    bot: data.bot,
    acting: data.acting,
    step: data.step,
    index: data.index,
    call: data.call,
    input: data.input,
    decision: null,
    expired: false,
    closed: false,
    expires_at: data.expires_at,
    seq: event.seq,
    ...(typeof data.direct === "boolean" ? { direct: data.direct } : {}),
    ...(typeof data.can_answer === "boolean" ? { can_answer: data.can_answer } : {}),
    ...(typeof data.waiting_on === "string" ? { waiting_on: data.waiting_on } : {}),
  };
}

export function questionDecision(value: unknown): QuestionDecision | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const decision = value as Record<string, unknown>;
  if (decision.kind === "skipped") return { kind: "skipped" };
  if (decision.kind !== "answered" || typeof decision.text !== "string") return null;
  const parsed: Extract<QuestionDecisionView, { kind: "answered" }> = {
    kind: "answered",
    text: decision.text,
  };
  if (typeof decision.option === "number") parsed.option = decision.option;
  if (
    Array.isArray(decision.options) &&
    decision.options.every((index) => typeof index === "number" && Number.isInteger(index))
  ) {
    parsed.options = [...(decision.options as number[])];
  }
  if (
    Array.isArray(decision.answers) &&
    decision.answers.every(
      (answer) =>
        answer !== null &&
        typeof answer === "object" &&
        !Array.isArray(answer) &&
        typeof (answer as { id?: unknown }).id === "string",
    )
  ) {
    parsed.answers = decision.answers as Extract<
      QuestionDecisionView,
      { kind: "answered" }
    >["answers"];
  }
  return parsed;
}

// A read can describe the record before a live event landed. The newer event
// wins; otherwise the read supplies the historical answer or expiry. A Run end
// the page already saw still closes an unanswered Question.
export function mergeQuestions(
  listed: QuestionView[],
  shown: Record<string, QuestionView>,
): Record<string, QuestionView> {
  const merged = { ...shown };
  for (const question of listed) {
    const known = merged[question.question];
    const knownClosed =
      known?.closed === true || known?.expired === true || known?.decision != null;
    const listedClosed =
      question.closed === true || question.expired === true || question.decision != null;
    if (known && knownClosed && !listedClosed) continue;
    if (known && compareSeq(known.seq, question.seq) > 0 && !listedClosed) continue;
    if (known && listedClosed && compareSeq(known.seq, question.seq) > 0) continue;
    merged[question.question] = {
      ...question,
      closed: question.closed === true || known?.closed === true,
    };
  }
  return merged;
}

export interface QuestionEvent {
  seq: string;
  decision?: QuestionDecision;
  expired?: boolean;
  closed?: boolean;
}

export function applyQuestionEvent(
  questions: Record<string, QuestionView>,
  id: string,
  event: QuestionEvent,
): void {
  const known = questions[id];
  if (!known || compareSeq(event.seq, known.seq) < 0) return;
  questions[id] = {
    ...known,
    ...(event.decision ? { decision: event.decision } : {}),
    ...(event.expired ? { expired: true } : {}),
    ...(event.closed ? { closed: true } : {}),
    seq: event.seq,
  };
}
