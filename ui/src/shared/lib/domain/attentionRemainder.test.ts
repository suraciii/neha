import { describe, expect, it } from "vitest";
import type { AttentionItem, TaskRequestAttentionItem } from "@/shared/api";
import {
  type AttentionLocalHandled,
  attentionMemberIdentities,
  localHandledCounts,
  migrateLocalHandled,
  reconcileLocalHandled,
} from "./attentionRemainder";

function taskRequest(seq: string): TaskRequestAttentionItem {
  return {
    task: "t1",
    board: "bd1",
    conversation_kind: "board",
    board_name: "Launch",
    thread: "th1",
    kind: "blocked",
    state: "blocked",
    waiting_on: "u1",
    created_at: "2026-01-01T00:00:00.000Z",
    seq,
  } as TaskRequestAttentionItem;
}

function rawTask(seq: string): AttentionItem {
  return {
    kind: "control_request",
    conversation: "bd1",
    conversation_kind: "board",
    bot: "b1",
    run: "r1",
    id: "task:t1",
    created_at: "2026-01-01T00:00:00.000Z",
    waiting_on: "u1",
    summary: "Blocked",
  } as AttentionItem;
}

describe("attention remainder reconciliation", () => {
  it("deducts a same-generation success even after the local card left, but not across generations", () => {
    const identity = "q1|question|2026-01-01T00:00:00.000Z||r1|h1";
    const handled: Record<string, AttentionLocalHandled> = {
      q1: { generation: 1, identity, members: ["q1", "q2"] },
    };
    expect(
      localHandledCounts(handled, {
        generation: 1,
        identities: new Map(),
        trustedKeys: new Set(),
      }),
    ).toEqual({ active: 1, trusted: 0 });
    expect(
      localHandledCounts(handled, {
        generation: 2,
        identities: new Map(),
        trustedKeys: new Set(),
      }),
    ).toEqual({ active: 0, trusted: 0 });
    expect(
      localHandledCounts(handled, {
        generation: 2,
        identities: new Map([["q1", identity]]),
        trustedKeys: new Set(["q1"]),
      }),
    ).toEqual({ active: 1, trusted: 1 });
  });

  it("does not deduct a dropped request or a new round of the same Task", () => {
    const first = attentionMemberIdentities({ entries: [], taskRequests: [taskRequest("10")] });
    const second = attentionMemberIdentities({ entries: [], taskRequests: [taskRequest("11")] });
    const firstIdentity = first.get("task:t1")!;
    const secondIdentity = second.get("task:t1")!;
    expect(firstIdentity).not.toBe(secondIdentity);
    const handled: Record<string, AttentionLocalHandled> = {
      "task:t1": {
        generation: 1,
        identity: firstIdentity,
        members: ["task:t1"],
      },
    };
    expect(
      localHandledCounts(handled, {
        generation: 2,
        identities: second,
        trustedKeys: new Set(["task:t1"]),
      }),
    ).toEqual({ active: 0, trusted: 0 });
    expect(migrateLocalHandled(handled, 2, second)).toEqual({});
    expect(migrateLocalHandled(handled, 2, first)).toEqual({
      "task:t1": { generation: 2, identity: firstIdentity, members: ["task:t1"] },
    });
  });

  it("skips post-projection muted keys and keeps raw-item identities for calibration", () => {
    const identities = attentionMemberIdentities({
      entries: [],
      attentionItems: [rawTask("10")],
    });
    const identity = identities.get("task:t1")!;
    expect(identity).toContain("task:t1|control_request|");
    const handled: Record<string, AttentionLocalHandled> = {
      "task:t1": { generation: 1, identity, members: ["task:t1"] },
    };
    expect(
      localHandledCounts(handled, {
        generation: 1,
        identities,
        mutedKeys: new Set(["task:t1"]),
        trustedKeys: new Set(["task:t1"]),
      }),
    ).toEqual({ active: 0, trusted: 0 });
  });

  it("never deducts a raw row the projection already excluded or an unproven cross-generation receipt", () => {
    const identity = "a|question|2026-01-01T00:00:00.000Z||r1|g1";
    const handled: Record<string, AttentionLocalHandled> = {
      a: { generation: 1, identity, members: ["a", "z"] },
    };
    const identities = new Map([
      ["a", identity],
      ["z", "z|question|2026-01-01T00:00:00.000Z||r2|h1"],
    ]);
    // The projection was taken while the scope was already muted: the explicit
    // total excluded a, so the old receipt must not subtract it again.
    expect(
      reconcileLocalHandled(handled, {
        generation: 2,
        identities,
        excludedKeys: new Set(["a"]),
        trustedKeys: new Set(),
      }),
    ).toEqual({ active: 0, trusted: 0, handledKeys: new Set(["a"]) });
    // A projection taken while the mute table was unknown proves nothing
    // across generations; the same-generation answer still deducts.
    expect(
      reconcileLocalHandled(handled, {
        generation: 2,
        identities,
        uncertainKeys: new Set(["a"]),
      }).active,
    ).toBe(0);
    expect(
      reconcileLocalHandled(handled, {
        generation: 1,
        identities,
        uncertainKeys: new Set(["a"]),
      }).active,
    ).toBe(1);
    // Once the confirmed projection proves the request was counted, the
    // receipt converges and deducts exactly once.
    expect(
      reconcileLocalHandled(handled, {
        generation: 2,
        identities,
      }).active,
    ).toBe(1);
  });
});
