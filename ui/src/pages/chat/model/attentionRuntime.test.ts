import { describe, expect, it, vi } from "vitest";

import type {
  Approval,
  Commands,
  OutgoingDraft,
  OutgoingDraftValues,
  QuestionView,
} from "@/shared/api";
import { createAttentionRuntime } from "./attentionRuntime";
import { emptyChatState } from "./store";

function draft(overrides: Partial<OutgoingDraft> = {}): OutgoingDraft {
  return {
    source: "email",
    kind: "email",
    values: {
      to: "ada@example.com",
      subject: "Weekly update",
      body: "Hello from Neha.",
    },
    binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
    ...overrides,
  };
}

function approval(id: string, outgoing?: OutgoingDraft): Approval {
  return {
    approval: id,
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "run_skill_script",
    summary: "run_skill_script: email/mail-send.sh",
    reason: "rule",
    rule: null,
    seq: "10",
    ...(outgoing === undefined ? {} : { outgoing_draft: outgoing }),
  };
}

function runtime() {
  const state = emptyChatState();
  const command = vi.fn(
    async (_name: string, args: { approval: string; allow: boolean; lasting: boolean }) => ({
      approval: args.approval,
      run: "r1",
      user: "u1",
      status: args.allow ? "allowed" : "denied",
    }),
  );
  const setChatState = ((update: unknown) => {
    if (typeof update === "function") (update as (draft: typeof state) => void)(state);
    else if (update && typeof update === "object") Object.assign(state, update);
  }) as never;
  const updateChat = vi.fn((patch: Partial<typeof state>) => {
    Object.assign(state, patch);
  });
  const attention = createAttentionRuntime({
    commands: { command } as unknown as Commands,
    epochs: { run: () => 1 } as never,
    chat: state,
    setChatState,
    updateChat,
    updateShell: vi.fn(),
    isGroupConversation: () => false,
    lastingAllowed: () => true,
    answerGroupApproval: vi.fn(),
    isFollowing: () => false,
    resumeRun: vi.fn(),
  });
  return { state, command, attention, updateChat };
}

describe("attention runtime outgoing drafts", () => {
  it("sends edited values with a one-time allow and never sends lasting for a draft", async () => {
    const world = runtime();
    const card = approval("a1", draft());
    world.state.approvals = [card];
    world.state.pending = { a1: card };

    await world.attention.decideApproval(card, true, true, {
      to: "final@example.com",
      subject: "  ",
      body: "Final body.",
    } as OutgoingDraftValues);

    expect(world.command).toHaveBeenCalledWith("approval_decide", {
      approval: "a1",
      allow: true,
      lasting: false,
      outgoing_draft: { to: "final@example.com", body: "Final body." },
    });
    expect(card.decided).toBe(true);
    expect(card.decidedLasting).toBe(false);
    expect(card.decided_outgoing_draft).toEqual({
      to: "final@example.com",
      body: "Final body.",
    });
  });

  it("declines a draft without carrying edited values", async () => {
    const world = runtime();
    const card = approval("a1", draft());
    world.state.approvals = [card];

    await world.attention.decideApproval(card, false, false, {
      to: "final@example.com",
      body: "Should not be sent.",
    });

    expect(world.command).toHaveBeenCalledWith("approval_decide", {
      approval: "a1",
      allow: false,
      lasting: false,
    });
    expect(card.decided).toBe(false);
    expect(card.decided_outgoing_draft).toBeUndefined();
  });

  it("skips outgoing draft cards in Allow all", async () => {
    const world = runtime();
    const draftCard = approval("a1", draft());
    const ordinary = approval("a2");
    world.state.approvals = [draftCard, ordinary];

    await world.attention.allowAllApprovals([draftCard, ordinary]);

    expect(world.command).toHaveBeenCalledTimes(1);
    expect(world.command).toHaveBeenCalledWith("approval_decide", {
      approval: "a2",
      allow: true,
      lasting: false,
    });
    expect(draftCard.decided).toBeUndefined();
    expect(ordinary.decided).toBe(true);
  });

  it("skips HTTP Vault fill cards in Allow all", async () => {
    const world = runtime();
    const httpCard = {
      ...approval("a1"),
      tool: "browser_act",
      reason: "review" as const,
      arguments: {
        actions: [{ kind: "fill_secret", target: "@e2", entry: "bank", field: "password" }],
      },
      http_fill_origin: "http://127.0.0.1:8080",
    };
    const ordinary = approval("a2");
    world.state.approvals = [httpCard, ordinary];

    await world.attention.allowAllApprovals([httpCard, ordinary]);

    expect(world.command).toHaveBeenCalledTimes(1);
    expect(world.command).toHaveBeenCalledWith("approval_decide", {
      approval: "a2",
      allow: true,
      lasting: false,
    });
    expect(httpCard.decided).toBeUndefined();
    expect(ordinary.decided).toBe(true);
  });

  it("leaves app-access and foreground consent cards for a direct answer", async () => {
    const world = runtime();
    const ordinary = approval("a2");
    const appAccess = { ...approval("a-app"), reason: "app_access" as const };
    const appForeground = { ...approval("a-front"), reason: "app_foreground" as const };
    world.state.approvals = [appAccess, ordinary, appForeground];

    await world.attention.allowAllApprovals([appAccess, ordinary, appForeground]);

    expect(world.command).toHaveBeenCalledTimes(1);
    expect(world.command).toHaveBeenCalledWith("approval_decide", {
      approval: "a2",
      allow: true,
      lasting: false,
    });
    expect(appAccess.decided).toBeUndefined();
    expect(appForeground.decided).toBeUndefined();
    expect(ordinary.decided).toBe(true);
  });
});

describe("attention runtime question decisions", () => {
  const sampleQuestion: QuestionView = {
    question: "q1",
    answer: null,
    message: "m1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: "c1",
    input: { text: "Which environment?", options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "10",
  };

  it("applies the Space's returned decision before clearing decidingQuestion", async () => {
    const world = runtime();
    world.state.questions = { q1: { ...sampleQuestion } };
    const seenWhenCleared: unknown[] = [];
    world.updateChat.mockImplementation((patch) => {
      Object.assign(world.state, patch);
      if (patch.decidingQuestion === null) {
        seenWhenCleared.push(world.state.questions.q1?.decision);
      }
    });
    world.command.mockResolvedValueOnce({
      question: "q1",
      run: "r1",
      user: "u1",
      decision: { kind: "answered", text: "Staging", option: 0 },
    } as never);

    const current = world.state.questions.q1;
    if (!current) throw new Error("missing sample question");
    await world.attention.decideQuestion(current, {
      kind: "answered",
      text: "Staging",
      option: 0,
    });

    expect(seenWhenCleared).toEqual([{ kind: "answered", text: "Staging", option: 0 }]);
    expect(world.state.decidingQuestion).toBeNull();
  });

  it("leaves an expired question_decide response unsettled for neha.question.expired", async () => {
    const world = runtime();
    world.state.questions = { q1: { ...sampleQuestion } };
    world.command.mockResolvedValueOnce({
      question: "q1",
      run: "r1",
      user: "u1",
      status: "expired",
    } as never);

    const current = world.state.questions.q1;
    if (!current) throw new Error("missing sample question");
    await world.attention.decideQuestion(current, { kind: "skipped" });

    expect(world.state.questions.q1?.decision).toBeNull();
    expect(world.state.decidingQuestion).toBeNull();
  });
});

describe("attention runtime question origin hydration", () => {
  type OriginCommand = (name: string, args?: unknown, timeout?: number) => Promise<unknown>;

  function pendingQuestion(run: string, acting = "u1"): QuestionView {
    return {
      question: `q-${run}`,
      answer: null,
      message: `m-${run}`,
      run,
      chat: "g1",
      bot: "b1",
      acting,
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick a time" },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
  }

  function originRuntime(command: OriginCommand, accountId = "u1") {
    const state = emptyChatState();
    const setChatState = ((update: unknown) => {
      if (typeof update === "function") (update as (draft: typeof state) => void)(state);
      else if (update && typeof update === "object") Object.assign(state, update);
    }) as never;
    const registry = {
      originOf: vi.fn(() => undefined),
      noteRunContext: vi.fn(),
      markSubagent: vi.fn(),
    };
    let runEpoch = 1;
    let sessionEpoch = 1;
    const attention = createAttentionRuntime({
      commands: { command } as unknown as Commands,
      epochs: {
        run: () => runEpoch,
        session: () => sessionEpoch,
      } as never,
      chat: state,
      setChatState,
      updateChat: vi.fn(),
      updateShell: vi.fn(),
      isGroupConversation: () => true,
      lastingAllowed: () => false,
      answerGroupApproval: vi.fn(),
      isFollowing: () => false,
      resumeRun: vi.fn(),
      accountId: () => accountId,
      runRegistry: registry,
    });
    return {
      attention,
      registry,
      state,
      switchConversation: () => {
        runEpoch += 1;
      },
    };
  }

  it("dedupes origin reads and keeps the result when the conversation switches", async () => {
    let resolveRun!: (view: unknown) => void;
    const command = vi.fn(
      (_name: string, _args?: unknown, _timeout?: number) =>
        new Promise<unknown>((resolve) => {
          resolveRun = resolve;
        }),
    );
    const world = originRuntime(command);
    const question = pendingQuestion("r1");

    world.attention.adoptQuestions([question]);
    world.attention.adoptQuestions([question]);
    expect(command).toHaveBeenCalledTimes(1);
    expect(command).toHaveBeenCalledWith("run_show", { run: "r1" }, 10_000);

    world.switchConversation();
    resolveRun({ id: "r1", origin: "user", subagent: null });
    await vi.waitFor(() =>
      expect(world.registry.noteRunContext).toHaveBeenCalledWith("r1", "user"),
    );
  });

  it("does not read another member's Question through run_show", () => {
    const command = vi.fn(async () => ({ id: "r1", origin: "user", subagent: null }));
    const world = originRuntime(command, "u1");

    world.attention.adoptQuestions([pendingQuestion("r1", "u2")]);
    expect(command).not.toHaveBeenCalled();
    expect(world.state.questions["q-r1"]?.acting).toBe("u2");
  });
});
