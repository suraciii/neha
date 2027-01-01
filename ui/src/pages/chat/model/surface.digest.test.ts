import { describe, expect, it } from "vitest";
import type { Account, Commands, ComputerUpdateNotice } from "@/shared/api";
import { type AttentionGroups, EMPTY_ATTENTION_GROUPS } from "@/shared/lib/domain";
import type { ChatRuntime } from "./runtime";
import { type ChatState, type DigestCardState, emptyChatState } from "./store";
import { type ChatPageDeps, createChatPageSurface } from "./surface";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

function openDigest(overrides: Partial<DigestCardState> = {}): DigestCardState {
  return {
    fingerprint: "fp-1",
    summary: "Summary.",
    source: "fallback",
    waiting: 0,
    unreadOutcomes: 0,
    backlog: 2,
    collapsed: false,
    trigger: "away",
    computerUpdates: [],
    ...overrides,
  };
}

function surfaceFor(options: {
  chat: Partial<ChatState>;
  attention?: AttentionGroups;
  waiting?: number;
  previews?: string[];
}) {
  const chat = { ...emptyChatState(), ...options.chat } as ChatState;
  const noop = () => undefined;
  const runtime = new Proxy(
    {
      attentionEntries: () => [],
      digestWaiting: () => options.waiting ?? 0,
      digestWaitingPreviews: () => options.previews ?? [],
      digestToggleCollapsed: noop,
      digestDismiss: noop,
    } as Record<PropertyKey, unknown>,
    {
      get: (target, property) => (property in target ? target[property] : noop),
    },
  ) as unknown as ChatRuntime;
  const deps = {
    runtime,
    chat,
    commands: {} as Commands,
    account: () => account,
    attentionGroups: () => options.attention ?? EMPTY_ATTENTION_GROUPS,
    boards: () => [],
  } as unknown as ChatPageDeps;
  return createChatPageSurface(deps);
}

describe("digest card view guards", () => {
  it("hides a snapshot until attention has hydrated", () => {
    const surface = surfaceFor({
      chat: { digest: openDigest(), attentionLoaded: false },
      waiting: 2,
    });
    expect(surface.digest.card()).toBeNull();
  });

  it("never paints an empty projection or a blocking update alone", () => {
    const updates = [
      { computer_id: "c1", name: "Desk", status: "update_required" },
    ] as ComputerUpdateNotice[];
    const empty = surfaceFor({
      chat: { digest: openDigest({ computerUpdates: updates }), attentionLoaded: true },
      waiting: 0,
    });
    expect(empty.digest.card()).toBeNull();
  });

  it("passes the unmuted waiting count and safe previews to the card", () => {
    const attention: AttentionGroups = {
      ...EMPTY_ATTENTION_GROUPS,
      done: [
        {
          board: "bd1",
          board_name: "Launch",
          task: "t1",
          thread: "th1",
          title: "Done",
          state: "completed",
          result_hint: "",
          files: [],
          pages: [],
          at: "2026-01-01T00:00:00.000Z",
          seq: "1",
        },
      ],
      counts: { waiting: 0, retryable: 0, progress: 0, done: 1 },
    };
    const surface = surfaceFor({
      chat: { digest: openDigest(), attentionLoaded: true },
      attention,
      waiting: 1,
      previews: ["Which environment?"],
    });
    const card = surface.digest.card();
    expect(card?.waitingRequests).toBe(1);
    expect(card?.waitingPreviews).toEqual(["Which environment?"]);
    expect(card?.attention.done).toHaveLength(1);
  });
});
