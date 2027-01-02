import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Account, Commands, NotificationList, RecordEvent } from "@/shared/api";
import { createNotificationMutes } from "./notifications";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

function harness(
  listMutes: () => Promise<NotificationList>,
  command: () => Promise<unknown> = vi.fn(async () => ({})),
) {
  return createNotificationMutes({
    commands: { command } as unknown as Commands,
    account: () => account,
    listMutes,
  });
}

function mutedEvent(
  scope: NotificationList["mutes"][number]["scope"],
  muted: boolean,
): RecordEvent {
  return {
    seq: "1",
    kind: "neha.notification.muted",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: account.id },
    data: { user: account.id, scope, muted },
  };
}

describe("notification mute restoration", () => {
  it("distinguishes an unconfirmed table, a failed read, and a loaded empty table", async () => {
    let fail = true;
    let answer: NotificationList = { mutes: [] };
    const mutes = harness(async () => {
      if (fail) throw new Error("notification_list unavailable");
      return answer;
    });
    const group = { kind: "group", group: "g1" } as const;
    const bot = { kind: "bot", bot: "b1" } as const;

    // Before any read every scope is unconfirmed rather than unmuted.
    expect(mutes.muteState(group)).toBe("unknown");
    expect(mutes.muteState(bot)).toBe("unknown");

    // A failed read keeps them unconfirmed; a live event still confirms its
    // own scope.
    await mutes.loadMutes();
    expect(mutes.muteState(group)).toBe("unknown");
    mutes.applyEvent(mutedEvent(bot, true));
    expect(mutes.muteState(bot)).toBe("muted");
    expect(mutes.muteState(group)).toBe("unknown");
    mutes.applyEvent(mutedEvent(bot, false));
    expect(mutes.muteState(bot)).toBe("unmuted");
    expect(mutes.muteState(group)).toBe("unknown");

    // A later successful read, including an empty list, confirms every scope.
    fail = false;
    answer = { mutes: [] };
    await mutes.loadMutes();
    expect(mutes.muteState(group)).toBe("unmuted");
    expect(mutes.muteState(bot)).toBe("unmuted");

    // Reset returns the session to unconfirmed.
    mutes.reset();
    flush();
    expect(mutes.muteState(group)).toBe("unknown");
  });

  it("merges every listed scope", async () => {
    const mutes = harness(async () => ({
      mutes: [
        { scope: { kind: "bot", bot: "b1" }, muted: true },
        { scope: { kind: "group", group: "g1" }, muted: true },
        { scope: { kind: "board", board: "bd1" }, muted: true },
        { scope: { kind: "space" }, muted: false },
      ],
    }));

    await mutes.loadMutes();

    expect(mutes.muted({ kind: "bot", bot: "b1" })).toBe(true);
    expect(mutes.muted({ kind: "group", group: "g1" })).toBe(true);
    expect(mutes.muted({ kind: "board", board: "bd1" })).toBe(true);
    expect(mutes.muted({ kind: "space" })).toBe(false);
  });

  it("drops old unmuted admissions on invalidate while keeping known mutes", async () => {
    let fail = false;
    const mutes = harness(async () => {
      if (fail) throw new Error("notification_list unavailable");
      return { mutes: [] };
    });
    const group = { kind: "group", group: "g1" } as const;
    const bot = { kind: "bot", bot: "b1" } as const;

    await mutes.loadMutes();
    expect(mutes.muteState(group)).toBe("unmuted");
    expect(mutes.muteState(bot)).toBe("unmuted");
    mutes.applyEvent(mutedEvent(group, true));

    // A reconnect invalidates the old empty-table proof: the known mute stays,
    // but the old unmuted scope is unconfirmed until the new generation
    // confirms it.
    mutes.invalidate();
    expect(mutes.muteState(group)).toBe("muted");
    expect(mutes.muteState(bot)).toBe("unknown");

    // A failed read keeps the new generation unconfirmed; a fresh event
    // confirms only its own scope.
    fail = true;
    await mutes.loadMutes();
    expect(mutes.muteState(bot)).toBe("unknown");
    mutes.applyEvent(mutedEvent(bot, false));
    expect(mutes.muteState(bot)).toBe("unmuted");
    expect(mutes.muteState(group)).toBe("muted");

    // A later successful empty list confirms every scope in the new
    // generation, while the known mute remains muted.
    fail = false;
    await mutes.loadMutes();
    expect(mutes.muteState(bot)).toBe("unmuted");
    expect(mutes.muteState(group)).toBe("unmuted");
  });

  it("ignores an old-generation list and lets fresh events survive a stale list", async () => {
    const answers: ((list: NotificationList) => void)[] = [];
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answers.push(resolve);
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    const bot = { kind: "bot", bot: "b1" } as const;

    const oldLoad = mutes.loadMutes();
    mutes.invalidate();
    const newLoad = mutes.loadMutes();
    expect(answers).toHaveLength(2);

    // The previous generation's answer arrives late: it must not confirm the
    // new generation.
    answers[0]!({ mutes: [] });
    await oldLoad;
    expect(mutes.muteState(group)).toBe("unknown");
    expect(mutes.muteState(bot)).toBe("unknown");

    // A fresh event in the new generation confirms its scope and must not be
    // rolled back by the list that was already in flight.
    mutes.applyEvent(mutedEvent(bot, false));
    answers[1]!({
      mutes: [
        { scope: group, muted: true },
        { scope: bot, muted: true },
      ],
    });
    await newLoad;
    expect(mutes.muteState(group)).toBe("muted");
    expect(mutes.muteState(bot)).toBe("unmuted");
  });

  it("keeps a current-generation fact when a historical mute replays after the table", async () => {
    const group = { kind: "group", group: "g1" } as const;
    const unmuted = harness(async () => ({ mutes: [] }));
    await unmuted.loadMutes();
    expect(unmuted.muteFact(group)).toEqual({ state: "unmuted", revision: null });
    expect(unmuted.muteIsCurrent(group)).toBe(true);
    unmuted.applyEvent(mutedEvent(group, true), { historical: true });
    expect(unmuted.muteFact(group)).toEqual({ state: "unmuted", revision: null });
    expect(unmuted.muteIsCurrent(group)).toBe(true);
    expect(unmuted.muteState(group)).toBe("unmuted");

    const listed = harness(async () => ({
      mutes: [{ scope: group, muted: true }],
    }));
    await listed.loadMutes();
    const before = listed.muteFact(group);
    expect(before.state).toBe("muted");
    expect(listed.muteIsCurrent(group)).toBe(true);
    listed.applyEvent(mutedEvent(group, true), { historical: true });
    expect(listed.muteFact(group)).toEqual(before);
    expect(listed.muteIsCurrent(group)).toBe(true);
  });

  it("keeps a current-generation unmuted fact when a historical mute lands before the table", async () => {
    const bot = { kind: "bot", bot: "b1" } as const;
    const answers: ((list: NotificationList) => void)[] = [];
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answers.push(resolve);
        }),
    );
    const loading = mutes.loadMutes();
    // The live event confirms this generation's unmuted fact while the table
    // has not answered yet.
    mutes.applyEvent(mutedEvent(bot, false));
    const fact = mutes.muteFact(bot);
    expect(fact).toEqual({ state: "unmuted", revision: null });
    expect(mutes.muteIsCurrent(bot)).toBe(true);
    expect(mutes.muteState(bot)).toBe("unmuted");
    expect(mutes.muted(bot)).toBe(false);

    // A historical mute from a resumed/gap page must not overwrite that newer
    // current-generation fact, advance its revision, or change its generation.
    mutes.applyEvent(mutedEvent(bot, true), { historical: true });
    expect(mutes.muteFact(bot)).toEqual({ state: "unmuted", revision: null });
    expect(mutes.muteFact(bot)).toEqual(fact);
    expect(mutes.muteIsCurrent(bot)).toBe(true);
    expect(mutes.muteState(bot)).toBe("unmuted");
    expect(mutes.muted(bot)).toBe(false);

    answers[0]?.({ mutes: [] });
    await loading;
    expect(mutes.muteState(bot)).toBe("unmuted");
  });

  it("merges listed mutes and clears scopes the server omitted", async () => {
    const kept = { kind: "bot", bot: "b1" } as const;
    const stale = { kind: "bot", bot: "b2" } as const;
    const mutes = harness(async () => ({
      mutes: [{ scope: kept, muted: true }],
    }));
    mutes.applyEvent(mutedEvent(kept, true));
    mutes.applyEvent(mutedEvent(stale, true));

    await mutes.loadMutes();

    expect(mutes.muted(kept)).toBe(true);
    expect(mutes.muted(stale)).toBe(false);
  });

  it("clears stale local state when the server lists a scope as unmuted", async () => {
    const scope = { kind: "board", board: "bd1" } as const;
    const mutes = harness(async () => ({ mutes: [{ scope, muted: false }] }));
    mutes.applyEvent(mutedEvent(scope, true));

    await mutes.loadMutes();

    expect(mutes.muted(scope)).toBe(false);
  });

  it("keeps a pending local mute that the server list predates", async () => {
    const scope = { kind: "group", group: "g1" } as const;
    let answer!: (list: NotificationList) => void;
    let finish!: () => void;
    const command = vi.fn(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({});
        }),
    );
    const mutes = harness(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
      command,
    );
    const writing = mutes.setMuted(scope, true);
    const loading = mutes.loadMutes();
    answer({ mutes: [] });

    await loading;
    expect(mutes.muted(scope)).toBe(true);
    expect(mutes.busy(scope)).toBe(true);
    finish();
    await expect(writing).resolves.toBe(true);
    expect(mutes.muted(scope)).toBe(true);
  });

  it("keeps a listed mute as the rollback fact when a concurrent write is refused", async () => {
    const scope = { kind: "group", group: "g1" } as const;
    let answer!: (list: NotificationList) => void;
    let reject!: (reason: Error) => void;
    const command = vi.fn(
      () =>
        new Promise((_resolve, rejectWrite) => {
          reject = rejectWrite;
        }),
    );
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answer = resolve;
        }),
      command,
    );

    const writing = mutes.setMuted(scope, true);
    const loading = mutes.loadMutes();
    answer({ mutes: [{ scope, muted: true }] });
    await loading;
    // The list answer is the trusted fallback while the local write waits.
    expect(mutes.muteState(scope)).toBe("muted");

    reject(new Error("notification_mute timed out"));
    await expect(writing).resolves.toBe(false);

    // A refused write rolls back to the listed mute, not to a pre-list false.
    expect(mutes.muted(scope)).toBe(true);
    expect(mutes.muteState(scope)).toBe("muted");
    expect(mutes.muteIsCurrent(scope)).toBe(true);
  });

  it("rolls a refused unmute back to the listed mute while the write was pending", async () => {
    const scope = { kind: "group", group: "g1" } as const;
    let answer!: (list: NotificationList) => void;
    let reject!: (reason: Error) => void;
    const command = vi.fn(
      () =>
        new Promise((_resolve, rejectWrite) => {
          reject = rejectWrite;
        }),
    );
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answer = resolve;
        }),
      command,
    );

    const writing = mutes.setMuted(scope, false);
    const loading = mutes.loadMutes();
    answer({ mutes: [{ scope, muted: true }] });
    await loading;
    expect(mutes.muteState(scope)).toBe("muted");

    reject(new Error("notification_mute refused"));
    await expect(writing).resolves.toBe(false);

    expect(mutes.muted(scope)).toBe(true);
    expect(mutes.muteState(scope)).toBe("muted");
  });

  it("keeps the list's unmuted fact when a pending mute write fails", async () => {
    const scope = { kind: "group", group: "g1" } as const;
    let answer!: (list: NotificationList) => void;
    let reject!: (reason: Error) => void;
    const command = vi.fn(
      () =>
        new Promise((_resolve, rejectWrite) => {
          reject = rejectWrite;
        }),
    );
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answer = resolve;
        }),
      command,
    );

    const writing = mutes.setMuted(scope, true);
    const loading = mutes.loadMutes();
    answer({ mutes: [] });
    await loading;
    reject(new Error("notification_mute refused"));
    await expect(writing).resolves.toBe(false);

    expect(mutes.muted(scope)).toBe(false);
    expect(mutes.muteState(scope)).toBe("unmuted");
  });

  it("keeps a live mute when the in-flight list predates it", async () => {
    const scope = { kind: "space" } as const;
    let answer!: (list: NotificationList) => void;
    const mutes = harness(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const loading = mutes.loadMutes();
    mutes.applyEvent(mutedEvent(scope, true));
    answer({ mutes: [] });

    await loading;
    expect(mutes.muted(scope)).toBe(true);
  });

  it("keeps an incremental event that arrives while the list is in flight", async () => {
    let answer!: (list: NotificationList) => void;
    const mutes = harness(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const loading = mutes.loadMutes();
    mutes.applyEvent(mutedEvent({ kind: "bot", bot: "b1" }, false));
    answer({ mutes: [{ scope: { kind: "bot", bot: "b1" }, muted: true }] });

    await loading;
    expect(mutes.muted({ kind: "bot", bot: "b1" })).toBe(false);
  });

  it("keeps a local write that is still pending when the list answers", async () => {
    let answer!: (list: NotificationList) => void;
    let finish!: () => void;
    const command = vi.fn(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({});
        }),
    );
    const mutes = harness(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
      command,
    );
    const writing = mutes.setMuted({ kind: "bot", bot: "b1" }, true);
    const loading = mutes.loadMutes();
    answer({ mutes: [{ scope: { kind: "bot", bot: "b1" }, muted: false }] });

    await loading;
    expect(mutes.muted({ kind: "bot", bot: "b1" })).toBe(true);
    finish();
    await writing;
  });

  it("serializes one scope and rolls every refused write back to the confirmed value", async () => {
    let rejectFirst!: (reason: Error) => void;
    let rejectSecond!: (reason: Error) => void;
    const command = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise((_resolve, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((_resolve, reject) => {
            rejectSecond = reject;
          }),
      );
    const mutes = harness(async () => ({ mutes: [] }), command);
    const scope = { kind: "bot", bot: "b1" } as const;

    const first = mutes.setMuted(scope, true);
    const second = mutes.setMuted(scope, false);
    await Promise.resolve();
    expect(mutes.busy(scope)).toBe(true);

    rejectFirst(new Error("first refused"));
    await expect(first).resolves.toBe(false);
    expect(mutes.busy(scope)).toBe(true);

    rejectSecond(new Error("second refused"));
    await expect(second).resolves.toBe(false);
    expect(command.mock.calls.map(([, args]) => args)).toEqual([
      { scope, muted: true },
      { scope, muted: false },
    ]);
    expect(mutes.muted(scope)).toBe(false);
    expect(mutes.busy(scope)).toBe(false);
  });

  it("keeps a pending write out of confirmed count facts until it is accepted", async () => {
    const scope = { kind: "group", group: "g1" } as const;
    let finish!: () => void;
    const command = vi.fn(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({});
        }),
    );
    const mutes = harness(async () => ({ mutes: [] }), command);
    await mutes.loadMutes();
    const revision = mutes.noteAttentionProjection();
    expect(mutes.muteStateAtProjection(scope)).toBe("unmuted");

    const writing = mutes.setMuted(scope, true);
    await Promise.resolve();
    // Display hides the scope optimistically, but the confirmed fact is still
    // unmuted and no revision has advanced.
    expect(mutes.muteState(scope)).toBe("muted");
    expect(mutes.muteFact(scope)).toEqual({ state: "unmuted", revision: null });
    expect(mutes.muteStateAtProjection(scope)).toBe("unmuted");

    finish();
    await expect(writing).resolves.toBe(true);
    expect(mutes.muteFact(scope)).toEqual({ state: "muted", revision: revision + 1 });
    // The projection snapshot still remembers that this scope was unmuted
    // when the count was taken, so this accepted write may correct it once.
    expect(mutes.muteStateAtProjection(scope)).toBe("unmuted");
  });

  it("marks scopes unconfirmed at projection time so a late mute is not double-subtracted", async () => {
    let answer!: (list: NotificationList) => void;
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answer = resolve;
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    const bot = { kind: "bot", bot: "b1" } as const;
    const loading = mutes.loadMutes();
    const revision = mutes.noteAttentionProjection();
    expect(mutes.muteStateAtProjection(group)).toBe("unknown");
    expect(mutes.muteStateAtProjection(bot)).toBe("unknown");

    answer({
      mutes: [
        { scope: group, muted: true },
        { scope: bot, muted: false },
      ],
    });
    await loading;
    expect(mutes.muteFact(group)).toEqual({ state: "muted", revision: revision + 1 });
    expect(mutes.muteFact(bot)).toEqual({ state: "unmuted", revision: null });
    // The list landed after the projection was applied. A muted row may
    // already have been excluded from that projection's count, so it is
    // remembered as muted and never subtracted twice; the unmuted scope is
    // remembered as confirmed unmuted there and may later correct the count.
    expect(mutes.muteStateAtProjection(group)).toBe("muted");
    expect(mutes.muteStateAtProjection(bot)).toBe("unmuted");
  });

  it("does not issue a third mute read when a stale generation answers after the new table succeeded", async () => {
    const answers: ((list: NotificationList) => void)[] = [];
    let calls = 0;
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          calls += 1;
          answers.push(resolve);
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    const oldLoad = mutes.loadMutes();
    mutes.invalidate();
    const newLoad = mutes.loadMutes();
    expect(calls).toBe(2);

    // The current generation succeeds first; the stale continuation must not
    // start another read after the table is already confirmed.
    answers[1]!({ mutes: [{ scope: group, muted: true }] });
    await newLoad;
    answers[0]!({ mutes: [] });
    await oldLoad;
    expect(calls).toBe(2);
    expect(mutes.muteState(group)).toBe("muted");

    // A stale answer with no current read yet still asks for the new
    // generation's table (N5-1).
    mutes.invalidate();
    const nextOld = mutes.loadMutes();
    mutes.invalidate();
    answers[2]!({ mutes: [] });
    await nextOld;
    expect(calls).toBe(4);
    answers[3]!({ mutes: [] });
    await Promise.resolve();
    await Promise.resolve();
    expect(mutes.muteState(group)).toBe("unmuted");
  });

  it("keeps a historical mute conservative without letting it block the table or admit an unmute", async () => {
    const answers: ((list: NotificationList) => void)[] = [];
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answers.push(resolve);
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    mutes.invalidate();
    // A historical mute may hide its scope, but it is not a current-generation
    // fact: previews stay withheld and the table can still clear it.
    mutes.applyEvent(mutedEvent(group, true), { historical: true });
    expect(mutes.muteState(group)).toBe("muted");
    expect(mutes.muteIsCurrent(group)).toBe(false);
    expect(mutes.muteFact(group)).toEqual({ state: "unknown", revision: null });
    const loading = mutes.loadMutes();
    answers[0]!({ mutes: [] });
    await loading;
    expect(mutes.muteState(group)).toBe("unmuted");
    expect(mutes.muteFact(group)).toEqual({ state: "unmuted", revision: null });

    // A historical unmute never grants a current-generation admission and
    // never erases a mute before the table answers.
    mutes.invalidate();
    mutes.applyEvent(mutedEvent(group, false), { historical: true });
    expect(mutes.muteState(group)).toBe("unknown");
    expect(mutes.muteFact(group)).toEqual({ state: "unknown", revision: null });
    mutes.applyEvent(mutedEvent(group, true));
    expect(mutes.muteState(group)).toBe("muted");
    mutes.invalidate();
    mutes.applyEvent(mutedEvent(group, false), { historical: true });
    expect(mutes.muteState(group)).toBe("muted");
    expect(mutes.muteIsCurrent(group)).toBe(false);
  });

  it("drops an attention count crossed by a live mute fact and re-baselines the next read", async () => {
    const answers: ((list: NotificationList) => void)[] = [];
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answers.push(resolve);
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    const loading = mutes.loadMutes();
    answers[0]!({ mutes: [] });
    await loading;
    expect(mutes.commitAttentionProjection(mutes.captureAttentionProjection())).not.toBeNull();
    const token = mutes.captureAttentionProjection();
    // A live mute lands while the attention read is on the wire: the old
    // count cannot prove whether the Space already excluded the scope.
    mutes.applyEvent(mutedEvent(group, true));
    expect(mutes.commitAttentionProjection(token)).toBeNull();
    expect(mutes.muteStateAtProjection(group)).toBe("unmuted");

    // A fresh read captured after the mute records the scope as already muted
    // at projection time, so a repeat event cannot subtract it again.
    const next = mutes.captureAttentionProjection();
    expect(mutes.commitAttentionProjection(next)).not.toBeNull();
    expect(mutes.muteStateAtProjection(group)).toBe("muted");
    mutes.applyEvent(mutedEvent(group, true));
    expect(mutes.muteFact(group).state).toBe("muted");
    expect(mutes.muteStateAtProjection(group)).toBe("muted");
  });

  it("commits a projection whose table lands between the attention send and answer", async () => {
    let answer!: (list: NotificationList) => void;
    const mutes = harness(
      () =>
        new Promise<NotificationList>((resolve) => {
          answer = resolve;
        }),
    );
    const group = { kind: "group", group: "g1" } as const;
    const loading = mutes.loadMutes();
    const token = mutes.captureAttentionProjection();
    expect(mutes.muteStateAtProjection(group)).toBe("unknown");
    answer({ mutes: [{ scope: group, muted: true }] });
    await loading;
    expect(mutes.commitAttentionProjection(token)).not.toBeNull();
    expect(mutes.muteStateAtProjection(group)).toBe("muted");
  });
});
