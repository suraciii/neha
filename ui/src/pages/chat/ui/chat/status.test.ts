import { describe, expect, it } from "vitest";
import type { Account, Approval, Bot, Chat } from "@/shared/api";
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

function statusOf(approvals: Approval[]) {
  const props = {
    account,
    users: [],
    bots: [bot],
    bot,
    chat,
    group: null,
    groupApprovals: undefined,
    approvals,
    credentials: [],
    questions: {},
    status: "waiting" as const,
    queue: null,
    waiting: null,
    waitingRun: null,
    groupWaitingOn: null,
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
