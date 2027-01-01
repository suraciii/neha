import { describe, expect, it } from "vitest";
import type { Message, RunActivity } from "@/shared/api";
import { repeatedTransientFailureAt } from "./failureConvergence";
import type { ChatRow } from "./rows";

const TRUNCATED = "I could not answer: the Provider cut the reply at its output limit";
const EMPTY = "The Model returned an empty reply.";
const INTERRUPTED =
  "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified";
const AUTH_ERROR = "The Provider rejected the request.";

function messageOf(
  id: string,
  text: string,
  options: {
    author?: { kind: "bot" | "user"; id: string };
    run?: string | null;
  } = {},
): Message {
  return {
    id,
    chat: "h1",
    author: options.author ?? { kind: "bot", id: "b1" },
    acting: null,
    text,
    file: null,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: options.run === undefined ? id : options.run,
  };
}

function rowOf(message: Message): ChatRow {
  return { message, id: message.id, app: false };
}

function failedActivity(
  run: string,
  error: string,
  errorCode: string | null,
  bot = "b1",
): RunActivity {
  return {
    run,
    bot,
    step: 1,
    actions: [],
    plan: [],
    files: [],
    error,
    errorCode,
    failed: true,
    usage: null,
  };
}

function repeated(
  messages: Message[],
  activities: RunActivity[],
  currentIndex = messages.length - 1,
): boolean {
  const rows = messages.map(rowOf);
  const index = new Map(activities.map((activity) => [activity.run, activity]));
  const current = messages[currentIndex];
  if (!current) throw new Error("missing current message");
  return repeatedTransientFailureAt(
    current,
    current.run === null ? undefined : index.get(current.run),
    rows,
    currentIndex,
    index,
    "zh-CN",
    false,
  );
}

describe("repeatedTransientFailureAt", () => {
  it("converges two consecutive transient failures from the same Bot across an interleaved User message", () => {
    const messages = [
      messageOf("u1", "Do the task", { author: { kind: "user", id: "u1" }, run: null }),
      messageOf("b1", TRUNCATED, { run: "r1" }),
      messageOf("u2", "Keep going", { author: { kind: "user", id: "u1" }, run: null }),
      messageOf("b2", EMPTY, { run: "r2" }),
    ];
    expect(
      repeated(messages, [
        failedActivity("r1", TRUNCATED, "truncated"),
        failedActivity("r2", EMPTY, "empty_reply"),
      ]),
    ).toBe(true);
  });

  it("does not converge after a non-transient failure", () => {
    const messages = [
      messageOf("b1", AUTH_ERROR, { run: "r1" }),
      messageOf("b2", TRUNCATED, { run: "r2" }),
    ];
    expect(
      repeated(messages, [
        failedActivity("r1", AUTH_ERROR, "auth_failed"),
        failedActivity("r2", TRUNCATED, "truncated"),
      ]),
    ).toBe(false);
  });

  it("never converges an interrupted warning as either the current or earlier failure", () => {
    const interruptedCurrent = [
      messageOf("b1", TRUNCATED, { run: "r1" }),
      messageOf("b2", INTERRUPTED, { run: "r2" }),
    ];
    expect(
      repeated(interruptedCurrent, [
        failedActivity("r1", TRUNCATED, "truncated"),
        failedActivity("r2", INTERRUPTED, "interrupted"),
      ]),
    ).toBe(false);

    const interruptedPrior = [
      messageOf("b1", INTERRUPTED, { run: "r1" }),
      messageOf("b2", EMPTY, { run: "r2" }),
    ];
    expect(
      repeated(interruptedPrior, [
        failedActivity("r1", INTERRUPTED, "interrupted"),
        failedActivity("r2", EMPTY, "empty_reply"),
      ]),
    ).toBe(false);
  });

  it("is broken by an intervening successful or kept-prose reply from the same Bot", () => {
    const successBetween = [
      messageOf("b1", TRUNCATED, { run: "r1" }),
      messageOf("b2", "All done.", { run: "r2" }),
      messageOf("b3", EMPTY, { run: "r3" }),
    ];
    expect(
      repeated(successBetween, [
        failedActivity("r1", TRUNCATED, "truncated"),
        failedActivity("r3", EMPTY, "empty_reply"),
      ]),
    ).toBe(false);

    const keptProseBetween = [
      messageOf("b1", TRUNCATED, { run: "r1" }),
      messageOf("b2", "Partial kept answer", { run: "r2" }),
      messageOf("b3", EMPTY, { run: "r3" }),
    ];
    expect(
      repeated(keptProseBetween, [
        failedActivity("r1", TRUNCATED, "truncated"),
        failedActivity("r2", TRUNCATED, "truncated"),
        failedActivity("r3", EMPTY, "empty_reply"),
      ]),
    ).toBe(false);
  });

  it("does not overwrite a current reply that kept generated prose", () => {
    const messages = [
      messageOf("b1", TRUNCATED, { run: "r1" }),
      messageOf("b2", "Kept prose", { run: "r2" }),
    ];
    expect(
      repeated(messages, [
        failedActivity("r1", TRUNCATED, "truncated"),
        failedActivity("r2", TRUNCATED, "truncated"),
      ]),
    ).toBe(false);
  });

  it("does not converge failures from different Bots", () => {
    const messages = [
      messageOf("b1", TRUNCATED, { author: { kind: "bot", id: "b1" }, run: "r1" }),
      messageOf("b2", EMPTY, { author: { kind: "bot", id: "b2" }, run: "r2" }),
    ];
    expect(
      repeated(messages, [
        failedActivity("r1", TRUNCATED, "truncated", "b1"),
        failedActivity("r2", EMPTY, "empty_reply", "b2"),
      ]),
    ).toBe(false);
  });
});
