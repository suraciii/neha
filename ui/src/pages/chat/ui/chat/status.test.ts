import { describe, expect, it } from "vitest";
import type { Account, Approval, Bot, Chat, Group, QuestionView } from "@/shared/api";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const bot = { id: "b1", owner: "u1", name: "Scout", picture: null } as unknown as Bot;
const chat = {
  id: "h1",
  owner: "u1",
  bot: "b1",
  bot_name: "Scout",
  bot_picture: null,
  bot_usable: true,
  status: "waiting",
  active_run: null,
  plan: null,
} as Chat;

function statusOf(
  approvals: Approval[],
  overrides: {
    questions?: Record<string, QuestionView>;
    runOriginOf?: (run: string) => string | undefined;
    isSubagentRun?: (run: string) => boolean;
    group?: Group | null;
    threaded?: boolean;
  } = {},
) {
  const props = {
    account,
    users: [],
    bots: [bot],
    bot,
    chat,
    group: overrides.group ?? null,
    threaded: overrides.threaded,
    groupApprovals: undefined,
    approvals,
    credentials: [],
    questions: overrides.questions ?? {},
    runOriginOf: overrides.runOriginOf,
    isSubagentRun: overrides.isSubagentRun,
    status: "waiting" as const,
    queue: null,
    waiting: null,
    waitingRun: null,
  };
  return createChatStatus(
    props as unknown as Parameters<typeof createChatStatus>[0],
    createChatIdentity(props),
  );
}

describe("chat status approval waiting", () => {
  it("treats an expired approval as ended even while its decision is unset", () => {
    const expired = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "rule",
      rule: null,
      expired: true,
    } as unknown as Approval;
    const status = statusOf([expired]);
    expect(status.approvalWaiting()).toBe(false);
    expect(status.waiting()).toEqual([]);
  });

  it("still reports an unexpired undecided approval as waiting", () => {
    const card = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "rule",
      rule: null,
    } as unknown as Approval;
    expect(statusOf([card]).approvalWaiting()).toBe(true);
  });
});

describe("chat status direct Question answers", () => {
  const question: QuestionView = {
    question: "q1",
    answer: null,
    message: "m1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: "ask",
    input: { text: "Pick one", options: ["One", "Two"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
  };

  it("treats only a foreground User Run's Question as the Chat's own answer wait", () => {
    const questions = { q1: question };
    expect(statusOf([], { questions, runOriginOf: () => "user" }).myQuestionWaiting()).toBe(true);
    for (const origin of ["automation", "process_event", "subagent_delivery", "board_task"]) {
      expect(statusOf([], { questions, runOriginOf: () => origin }).myQuestionWaiting()).toBe(
        false,
      );
    }
    expect(
      statusOf([], {
        questions,
        runOriginOf: () => "user",
        isSubagentRun: () => true,
      }).myQuestionWaiting(),
    ).toBe(false);
    expect(statusOf([], { questions }).myQuestionWaiting()).toBe(false);
  });

  it("lets a BoardTask Question answer directly only inside a threaded container", () => {
    const questions = { q1: question };
    const group = { id: "g1", name: "Team" } as unknown as Group;
    expect(
      statusOf([], {
        questions,
        group,
        threaded: true,
        runOriginOf: () => "board_task",
      }).myQuestionWaiting(),
    ).toBe(true);
    expect(
      statusOf([], {
        questions,
        group,
        threaded: true,
        runOriginOf: () => "user",
      }).myQuestionWaiting(),
    ).toBe(true);
    expect(
      statusOf([], {
        questions,
        group,
        threaded: true,
        runOriginOf: () => "board_task",
        isSubagentRun: () => true,
      }).myQuestionWaiting(),
    ).toBe(false);
    // A Group main stream has no Thread to answer in; the Space only accepts
    // a direct typed answer from a 1:1 Chat or a Thread.
    expect(
      statusOf([], {
        questions,
        group,
        runOriginOf: () => "user",
      }).myQuestionWaiting(),
    ).toBe(false);
    expect(
      statusOf([], {
        questions,
        group,
        runOriginOf: () => "board_task",
      }).myQuestionWaiting(),
    ).toBe(false);
  });
});
