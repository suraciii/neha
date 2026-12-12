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
});
