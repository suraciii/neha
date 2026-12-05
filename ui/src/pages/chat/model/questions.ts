// Question Cards and their Space-recorded outcomes. The record owns expiry;
// this page never starts a timer of its own.

import type { QuestionDecision, QuestionInput, QuestionView, RecordEvent } from "@/shared/api";
import { compareSeq } from "./seq";

export function questionRequested(event: RecordEvent): QuestionView | null {
  const data = event.data;
  const text = (key: string): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const question = text("question");
  const message = text("message");
  const run = text("run");
  const chat = text("chat");
  const bot = text("bot");
  const acting = text("acting");
  const call = text("call");
  const input = data.input;
  if (!question || !message || !run || !chat || !bot || !acting || !call) return null;
  if (!input || typeof input !== "object" || Array.isArray(input)) return null;
  const value = input as Record<string, unknown>;
  if (typeof value.text !== "string") return null;
  const parsed: QuestionInput = { text: value.text };
  if (Array.isArray(value.options))
    parsed.options = value.options.filter((option): option is string => typeof option === "string");
  if (typeof value.detail === "string") parsed.detail = value.detail;
  return {
    question,
    answer: null,
    message,
    run,
    chat,
    bot,
    acting,
    step: typeof data.step === "number" ? data.step : 0,
    index: typeof data.index === "number" ? data.index : 0,
    call,
    input: parsed,
    decision: null,
    expired: false,
    closed: data.closed === true,
    expires_at: text("expires_at"),
    seq: event.seq,
  };
}

export function questionDecision(value: unknown): QuestionDecision | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const decision = value as Record<string, unknown>;
  if (decision.kind === "skipped") return { kind: "skipped" };
  if (decision.kind !== "answered" || typeof decision.text !== "string") return null;
  return {
    kind: "answered",
    text: decision.text,
    ...(typeof decision.option === "number" ? { option: decision.option } : {}),
  };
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
