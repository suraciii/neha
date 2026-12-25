import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { dayLabel, setTimeZonePreference, timeOfDay } from "@/shared/lib/format";
import { buildCodingDirectory, type CodingDirectoryOptions } from "./codingDirectory";
import type { BackgroundProcessItem } from "./processes";

type Item = BackgroundProcessItem & {
  origin_message?: string;
  ended_at?: string;
};

const AT = "2026-05-01T09:00:00.000Z";
const AT_MS = Date.parse(AT);

function at(minutes: number): string {
  return new Date(AT_MS + minutes * 60_000).toISOString();
}

function dayBefore(minutes: number): string {
  return new Date(AT_MS - 24 * 60 * 60_000 + minutes * 60_000).toISOString();
}

function item(overrides: Partial<Item> = {}): Item {
  return {
    session_id: "turn-1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: AT,
    can_inspect: true,
    can_stop: true,
    chat: "c1",
    agent_tool: "dsh",
    label: "Work",
    ...overrides,
  };
}

function build(items: Item[], options: Partial<CodingDirectoryOptions> = {}) {
  return buildCodingDirectory(items, { chat: "c1", group: false, ...options });
}

function first<T>(items: readonly T[]): T {
  const value = items[0];
  if (value === undefined) throw new Error("expected an item");
  return value;
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-05-01T12:00:00.000Z") });
  setLocale("en-US");
  setTimeZonePreference("UTC");
});

afterEach(() => {
  vi.useRealTimers();
  setLocale("en-US");
  setTimeZonePreference("system");
});

describe("coding directory scope", () => {
  it("keeps only readable, recognized coding rows in the requested chat and thread", () => {
    const items = [
      item({ session_id: "dsh-1", label: "Readable" }),
      item({
        session_id: "backend",
        agent_tool: "dsh",
        command: "npm test",
        label: "Backend tool",
      }),
      item({
        session_id: "shell",
        agent_tool: undefined,
        command: "npm test",
        label: "Shell work",
      }),
      item({ session_id: "hidden", can_inspect: false, label: "Hidden" }),
      item({ session_id: "other-chat", chat: "c2", label: "Elsewhere" }),
      item({ session_id: "other-thread", thread: "t-other", label: "Other topic" }),
    ];
    const directory = build(items);
    expect(directory.entries.map((entry) => entry.focusTurnId).sort()).toEqual([
      "backend",
      "dsh-1",
      "other-thread",
    ]);
    expect(directory.scope).toEqual({ chat: "c1", thread: null, originMessage: null });

    const scoped = build(items, { thread: "t-other" });
    expect(scoped.entries.map((entry) => entry.focusTurnId)).toEqual(["other-thread"]);
    expect(scoped.scope).toEqual({
      chat: "c1",
      thread: "t-other",
      originMessage: null,
    });
  });

  it("excludes every conversation without a physical turn matching the message scope", () => {
    const items = [
      item({ session_id: "hit", origin_message: "m1", label: "Hit", status: "running" }),
      item({ session_id: "miss", origin_message: "m2", label: "Miss", status: "running" }),
    ];
    const directory = build(items, { originMessage: "m1" });
    expect(directory.entries.map((entry) => entry.focusTurnId)).toEqual(["hit"]);
    expect(directory.byOrigin.get("m1")?.map((hit) => hit.entry.focusTurnId)).toEqual(["hit"]);

    const none = build(items, { originMessage: "m-unknown" });
    expect(none.entries).toEqual([]);
    expect(none.active).toEqual([]);
    expect(none.ended).toEqual([]);
    expect(none.groups).toEqual([]);
    expect(none.byOrigin.size).toBe(0);
    expect(none.historyOpenByDefault).toBe(false);
    expect(none.title).toBe("coding.recent");
  });
});

describe("coding conversation merging", () => {
  it("merges adjacent same-identity turns only across a proved sequential hand-off", () => {
    const items = [
      item({
        session_id: "turn-2",
        agent_session_id: "sess-1",
        started_at: at(10),
        status: "running",
        can_stop: true,
        label: "Work",
      }),
      item({
        session_id: "turn-1",
        agent_session_id: "sess-1",
        started_at: at(0),
        status: "exited",
        ended_at: at(10),
        label: "Work",
      }),
    ];
    const directory = build(items);
    expect(directory.entries).toHaveLength(1);
    const entry = first(directory.entries);
    expect(entry.key).toBe("conv\0c1\0\0b1\0p1\0dsh\0turn-1");
    expect(entry.turns.map((turn) => turn.session_id)).toEqual(["turn-1", "turn-2"]);
    expect(entry.focusTurnId).toBe("turn-2");
    expect(entry.focusIndex).toBe(1);
    expect(entry.status).toBe("running");
    expect(entry.canStop).toBe(true);
    expect(entry.startedAt).toBe(Date.parse(at(0)));
    expect(entry.focusStartedAt).toBe(Date.parse(at(10)));
    expect(entry.endedAt).toBeNull();
  });

  it("reads the session id from the recorded command when the Space names none", () => {
    const items = [
      item({
        session_id: "cmd-1",
        agent_session_id: undefined,
        command: "dsh --session-id=sess-cmd",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Work",
      }),
      item({
        session_id: "cmd-2",
        agent_session_id: undefined,
        command: "dsh --session-id=sess-cmd",
        started_at: at(5),
        status: "running",
        label: "Work",
      }),
    ];
    const directory = build(items);
    expect(directory.entries).toHaveLength(1);
    expect(directory.entries[0]?.turns.map((turn) => turn.session_id)).toEqual(["cmd-1", "cmd-2"]);
  });

  it("keeps turns apart when the identity differs or no safe session id exists", () => {
    const left = item({
      session_id: "left",
      agent_session_id: "shared",
      started_at: at(0),
      status: "exited",
      ended_at: at(5),
      label: "Same work",
    });
    const right = item({
      session_id: "right",
      agent_session_id: "shared",
      started_at: at(5),
      status: "running",
      label: "Same work",
    });
    expect(build([left, right]).entries).toHaveLength(1);
    for (const change of [
      { bot: "b2" },
      { computer: "p2" },
      { agent_tool: "codex" as const },
      { thread: "t1" },
      { agent_session_id: "other-session" },
    ]) {
      expect(build([left, item({ ...right, ...change })]).entries).toHaveLength(2);
    }

    const noId = [
      item({
        session_id: "a",
        agent_session_id: undefined,
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
      }),
      item({ session_id: "b", agent_session_id: undefined, started_at: at(5), status: "running" }),
    ];
    expect(build(noId).entries).toHaveLength(2);

    const unsafe = [
      item({
        session_id: "a",
        agent_session_id: "bad id; rm",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
      }),
      item({
        session_id: "b",
        agent_session_id: "bad id; rm",
        started_at: at(5),
        status: "running",
      }),
    ];
    expect(build(unsafe).entries).toHaveLength(2);
  });

  it("splits on missing, invalid, or overlapping times and on two running turns", () => {
    const left = item({
      session_id: "a",
      agent_session_id: "sess-split",
      started_at: at(0),
      status: "exited",
      ended_at: at(5),
      label: "Work",
    });
    const right = item({
      session_id: "b",
      agent_session_id: "sess-split",
      started_at: at(10),
      status: "running",
      label: "Work",
    });
    expect(build([left, right]).entries).toHaveLength(1);
    // The hand-off boundary is inclusive.
    expect(
      build([item({ ...left, ended_at: at(10) }), item({ ...right, started_at: at(10) })]).entries,
    ).toHaveLength(1);

    const cases: Array<[Partial<Item>, Partial<Item>]> = [
      [{ ended_at: undefined }, {}],
      [{ ended_at: "not-a-date" }, {}],
      [{ status: "running" }, {}],
      [{}, { started_at: undefined }],
      [{}, { started_at: "not-a-date" }],
      [{}, { started_at: at(4) }],
    ];
    for (const [leftChange, rightChange] of cases) {
      expect(
        build([item({ ...left, ...leftChange }), item({ ...right, ...rightChange })]).entries,
      ).toHaveLength(2);
    }

    // Two live turns with the same id never merge, even in start order.
    const twoRunning = [
      item({
        session_id: "run-1",
        agent_session_id: "sess-live",
        started_at: at(0),
        status: "running",
        label: "Work",
      }),
      item({
        session_id: "run-2",
        agent_session_id: "sess-live",
        started_at: at(10),
        status: "running",
        label: "Work",
      }),
    ];
    expect(build(twoRunning).entries).toHaveLength(2);
  });

  it("resumes a chain after an ambiguous gap without bridging across it", () => {
    const items = [
      item({
        session_id: "a",
        agent_session_id: "sess-gap",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
      }),
      item({
        session_id: "b",
        agent_session_id: "sess-gap",
        started_at: at(4),
        status: "exited",
        ended_at: at(10),
      }),
      item({
        session_id: "c",
        agent_session_id: "sess-gap",
        started_at: at(10),
        status: "running",
      }),
    ];
    const entries = build(items).entries;
    expect(entries).toHaveLength(2);
    expect(entries.flatMap((entry) => entry.turns.map((turn) => turn.session_id)).sort()).toEqual([
      "a",
      "b",
      "c",
    ]);
    expect(
      entries.find((entry) => entry.turns.length === 2)?.turns.map((turn) => turn.session_id),
    ).toEqual(["b", "c"]);
  });
});

describe("coding conversation focus, end time, and stopping", () => {
  it("focuses the only running turn and otherwise the latest turn, breaking ties by session id", () => {
    const chain = [
      item({
        session_id: "t2",
        agent_session_id: "sess-chain",
        started_at: at(5),
        status: "running",
        can_stop: true,
        label: "Run",
      }),
      item({
        session_id: "t1",
        agent_session_id: "sess-chain",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Run",
      }),
    ];
    const running = first(build(chain).entries);
    expect(running.focusTurnId).toBe("t2");
    expect(running.focusIndex).toBe(1);
    expect(running.status).toBe("running");
    expect(running.canStop).toBe(true);

    const endedChain = [
      item({
        session_id: "three",
        agent_session_id: "sess-ended",
        started_at: at(10),
        status: "exited",
        ended_at: at(15),
        can_stop: true,
        label: "Three",
      }),
      item({
        session_id: "two",
        agent_session_id: "sess-ended",
        started_at: at(5),
        status: "exited",
        ended_at: at(10),
        label: "Two",
      }),
      item({
        session_id: "one",
        agent_session_id: "sess-ended",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "One",
      }),
    ];
    const ended = first(build(endedChain).entries);
    expect(ended.status).toBe("ended");
    expect(ended.focusTurnId).toBe("three");
    expect(ended.focusIndex).toBe(2);
    expect(ended.focusStartedAt).toBe(Date.parse(at(10)));
    expect(ended.startedAt).toBe(Date.parse(at(0)));
    expect(ended.endedAt).toBe(Date.parse(at(15)));
    expect(ended.canStop).toBe(false);
    expect(ended.title).toBe("Three");

    // Equal start times order by session id; the later turn is the focus.
    const tied = [
      item({
        session_id: "b",
        agent_session_id: "sess-tie",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Tie",
      }),
      item({
        session_id: "a",
        agent_session_id: "sess-tie",
        started_at: at(0),
        status: "exited",
        ended_at: at(0),
        label: "Tie",
      }),
    ];
    const tieEntry = first(build(tied).entries);
    expect(tieEntry.turns.map((turn) => turn.session_id)).toEqual(["a", "b"]);
    expect(tieEntry.focusTurnId).toBe("b");
  });

  it("trusts endedAt only from an exited turn's ended_at and only for ended conversations", () => {
    const running = item({
      session_id: "live",
      status: "running",
      ended_at: at(5),
      label: "Live",
    });
    const runningEntry = first(build([running]).entries);
    expect(runningEntry.status).toBe("running");
    expect(runningEntry.endedAt).toBeNull();

    const missing = first(
      build([
        item({ session_id: "missing", status: "exited", ended_at: undefined, label: "No end" }),
      ]).entries,
    );
    expect(missing.status).toBe("ended");
    expect(missing.endedAt).toBeNull();

    const invalid = first(
      build([
        item({ session_id: "invalid", status: "exited", ended_at: "not-a-date", label: "Bad end" }),
      ]).entries,
    );
    expect(invalid.endedAt).toBeNull();

    const trusted = first(
      build([item({ session_id: "trusted", status: "exited", ended_at: at(7), label: "Trusted" })])
        .entries,
    );
    expect(trusted.endedAt).toBe(Date.parse(at(7)));

    const chain = [
      item({
        session_id: "first",
        agent_session_id: "sess-times",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Times",
      }),
      item({
        session_id: "second",
        agent_session_id: "sess-times",
        started_at: at(5),
        status: "exited",
        ended_at: at(20),
        label: "Times",
      }),
    ];
    expect(build(chain).entries[0]?.endedAt).toBe(Date.parse(at(20)));
  });
});

describe("coding conversation titles", () => {
  it("never turns a command, path, id, or prompt into a title", () => {
    const directory = build(
      [
        item({
          session_id: "secret-session",
          agent_session_id: "sess-secret",
          label: undefined,
          command: "rm -rf /home/secret/project --token=abc",
          cwd: "/home/secret/project",
        }),
      ],
      { messagePreview: () => "Never shown" },
    );
    const entry = first(directory.entries);
    expect(entry.baseTitle).toBe("dsh");
    expect(entry.title).toBe("dsh");
    for (const forbidden of ["rm -rf", "/home/secret", "sess-secret", "secret-session", "Never"]) {
      expect(entry.title).not.toContain(forbidden);
      expect(entry.baseTitle).not.toContain(forbidden);
    }
  });

  it("walks the title ladder from a scrubbed label to topic, preview, tool, and neutral fallback", () => {
    const preview = vi.fn<(id: string) => string | null | undefined>();
    const withLabel = build(
      [
        item({
          session_id: "label",
          thread: "t1",
          origin_message: "m1",
          label: "  From label  ",
        }),
      ],
      { topicTitle: () => "Topic name", messagePreview: preview },
    ).entries[0];
    expect(withLabel?.baseTitle).toBe("From label");
    expect(withLabel?.threadTitle).toBe("Topic name");
    expect(preview).not.toHaveBeenCalled();

    const withTopic = build(
      [item({ session_id: "topic", thread: "t1", origin_message: "m1", label: undefined })],
      { topicTitle: () => "  Image uploads  ", messagePreview: preview },
    ).entries[0];
    expect(withTopic?.baseTitle).toBe("Image uploads");
    expect(preview).not.toHaveBeenCalled();

    preview.mockReturnValueOnce("  Fix the preview  ");
    const withPreview = build(
      [item({ session_id: "preview", origin_message: "m1", label: undefined })],
      { messagePreview: preview },
    ).entries[0];
    expect(withPreview?.baseTitle).toBe("Fix the preview");
    expect(preview).toHaveBeenCalledWith("m1");

    preview.mockReturnValueOnce("   ");
    const withBlankTopic = build(
      [item({ session_id: "blank", thread: "t1", origin_message: "m1", label: undefined })],
      { topicTitle: () => "   ", messagePreview: preview },
    ).entries[0];
    expect(withBlankTopic?.baseTitle).toBe("dsh");
    expect(withBlankTopic?.threadTitle).toBeNull();

    // The neutral tool name always stops the ladder before the group fallback;
    // that fallback is what names a topic-less group instead.
    const withGroup = build([item({ session_id: "group", label: undefined })], { group: true });
    expect(withGroup.entries[0]?.baseTitle).toBe("dsh");
    expect(withGroup.groups[0]?.title).toBe("Chats in this group");
    const withoutGroup = build([item({ session_id: "single", label: undefined })]);
    expect(withoutGroup.entries[0]?.baseTitle).toBe("dsh");
  });

  it("strips only the exact tool-label prefix and keeps the rest when it would be empty", () => {
    const cases: Array<[Partial<Item>, string]> = [
      [{ label: "dsh · Short task" }, "Short task"],
      [{ label: "dsh ·" }, "dsh ·"],
      [{ label: "dsh ·x" }, "dsh ·x"],
      [{ label: "xdsh · Short task" }, "xdsh · Short task"],
      [{ label: "Codex · Short task" }, "Codex · Short task"],
      [{ agent_tool: "codex", label: "Codex · Short task" }, "Short task"],
      [{ agent_tool: "codex", label: "dsh · Short task" }, "dsh · Short task"],
    ];
    for (const [overrides, expected] of cases) {
      const entry = build([item({ session_id: "prefix", ...overrides })]).entries[0];
      expect(entry?.baseTitle).toBe(expected);
    }
  });

  it("falls back to another turn's label when the focus turn has none", () => {
    const items = [
      item({
        session_id: "old",
        agent_session_id: "sess-label",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Earlier",
      }),
      item({
        session_id: "new",
        agent_session_id: "sess-label",
        started_at: at(5),
        status: "running",
        label: undefined,
      }),
    ];
    expect(build(items).entries[0]?.title).toBe("Earlier");

    const labeled = [
      item({
        session_id: "first",
        agent_session_id: "sess-labeled",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        label: "Oldest",
      }),
      item({
        session_id: "second",
        agent_session_id: "sess-labeled",
        started_at: at(5),
        status: "exited",
        ended_at: at(10),
        label: "Newer",
      }),
      item({
        session_id: "third",
        agent_session_id: "sess-labeled",
        started_at: at(10),
        status: "running",
        label: undefined,
      }),
    ];
    const directory = build(labeled);
    expect(directory.entries).toHaveLength(1);
    // The reverse scan finds the newest turn that still carries a label.
    expect(directory.entries[0]?.title).toBe("Newer");
  });
});

describe("shared and disambiguated titles", () => {
  it("lifts a shared prefix into the group's common title only when the suffixes really differ", () => {
    const items = [
      item({
        session_id: "one",
        thread: "t1",
        label: "dsh · 测试图片上传 · 单张长截图",
        started_at: at(0),
      }),
      item({
        session_id: "two",
        thread: "t1",
        label: "dsh · 测试图片上传 · 十张图片",
        started_at: at(1),
      }),
      item({
        session_id: "three",
        thread: "t1",
        label: "dsh · 测试图片上传 · 断网重试",
        started_at: at(2),
      }),
    ];
    const scoped = build(items, {
      group: true,
      thread: "t1",
      topicTitle: () => "Uploads",
    });
    expect(scoped.commonTitle).toBe("测试图片上传 · dsh");
    expect(scoped.groups).toHaveLength(1);
    expect(scoped.groups[0]?.title).toBeNull();
    expect(scoped.groups[0]?.commonTitle).toBe("测试图片上传 · dsh");
    expect(scoped.entries.map((entry) => entry.title)).toEqual([
      "单张长截图",
      "十张图片",
      "断网重试",
    ]);
    expect(scoped.entries.map((entry) => entry.baseTitle)).toEqual([
      "单张长截图",
      "十张图片",
      "断网重试",
    ]);

    const wholeGroup = build(items, {
      group: true,
      topicTitle: () => "Uploads",
    });
    expect(wholeGroup.commonTitle).toBeNull();
    expect(wholeGroup.groups[0]?.key).toBe("t1");
    expect(wholeGroup.groups[0]?.title).toBe("Uploads");
    expect(wholeGroup.groups[0]?.commonTitle).toBe("测试图片上传 · dsh");

    const multiSegment = build(
      [
        item({ session_id: "m1", thread: "t1", label: "A · B · x", started_at: at(0) }),
        item({ session_id: "m2", thread: "t1", label: "A · B · y", started_at: at(1) }),
      ],
      { group: true, thread: "t1" },
    );
    expect(multiSegment.commonTitle).toBe("A · B · dsh");
    expect(multiSegment.entries.map((entry) => entry.title)).toEqual(["x", "y"]);
  });

  it("does not lift a common title when the group has one row, mixed tools, empty suffixes, or equal suffixes", () => {
    const single = build([item({ label: "X · a" })], { group: true });
    expect(single.commonTitle).toBeNull();
    expect(single.entries[0]?.title).toBe("X · a");

    const mixed = build(
      [
        item({ session_id: "a", label: "X · a", started_at: at(0) }),
        item({ session_id: "b", agent_tool: "codex", label: "X · b", started_at: at(1) }),
      ],
      { group: true },
    );
    expect(mixed.commonTitle).toBeNull();
    expect(mixed.entries.map((entry) => entry.title).sort()).toEqual(["X · a", "X · b"]);

    const emptySuffix = build(
      [
        item({ session_id: "a", label: "X", started_at: at(0) }),
        item({ session_id: "b", label: "X · a", started_at: at(1) }),
      ],
      { group: true },
    );
    expect(emptySuffix.commonTitle).toBeNull();
    expect(emptySuffix.entries.map((entry) => entry.title).sort()).toEqual(["X", "X · a"]);

    const sameSuffix = build(
      [
        item({ session_id: "a", bot: "b1", label: "X · a", started_at: at(0) }),
        item({ session_id: "b", bot: "b2", label: "X · a", started_at: at(1) }),
      ],
      { group: true, botName: (bot) => (bot === "b1" ? "Neha" : "Scout") },
    );
    expect(sameSuffix.commonTitle).toBeNull();
    expect(sameSuffix.entries.map((entry) => entry.title).sort()).toEqual([
      "X · a · Neha",
      "X · a · Scout",
    ]);
  });

  it("disambiguates repeated names by Bot, then Computer, then start time, then a stable ordinal", () => {
    const byBot = build(
      [
        item({ session_id: "a", bot: "b1", label: "Fix", started_at: at(0) }),
        item({ session_id: "b", bot: "b2", label: "Fix", started_at: at(1) }),
      ],
      { botName: (bot) => (bot === "b1" ? "Neha Dev" : "Scout") },
    );
    expect(byBot.entries.map((entry) => entry.title)).toEqual(["Fix · Neha Dev", "Fix · Scout"]);

    const byComputer = build(
      [
        item({ session_id: "a", computer: "p1", label: "Fix", started_at: at(0) }),
        item({ session_id: "b", computer: "p2", label: "Fix", started_at: at(1) }),
      ],
      {
        botName: () => "Neha Dev",
        computerName: (computer) => (computer === "p1" ? "pluto" : "Studio"),
      },
    );
    expect(byComputer.entries.map((entry) => entry.title)).toEqual(["Fix · pluto", "Fix · Studio"]);

    const byTime = build(
      [
        item({ session_id: "a", label: "Fix", started_at: at(5) }),
        item({ session_id: "b", label: "Fix", started_at: at(0) }),
      ],
      { botName: () => "Neha Dev", computerName: () => "pluto" },
    );
    expect(byTime.entries.map((entry) => entry.title)).toEqual(["Fix · 09:00", "Fix · 09:05"]);

    const byOrdinal = build(
      [
        item({ session_id: "b", label: "Fix", started_at: at(0) }),
        item({ session_id: "a", label: "Fix", started_at: at(0) }),
      ],
      { botName: () => "Neha Dev", computerName: () => "pluto" },
    );
    expect(byOrdinal.entries.map((entry) => entry.title)).toEqual(["Fix · 1", "Fix · 2"]);

    // A cross-day start names the day beside the time.
    const previousDay = dayBefore(0);
    const crossDay = build(
      [
        item({ session_id: "a", label: "Fix", started_at: at(0) }),
        item({ session_id: "b", label: "Fix", started_at: previousDay }),
      ],
      { botName: () => "Neha Dev", computerName: () => "pluto" },
    );
    const expectedDay = `${dayLabel(previousDay, "en-US")} · ${timeOfDay(previousDay)}`;
    expect(crossDay.entries.map((entry) => entry.title).sort()).toEqual(
      ["Fix · 09:00", `Fix · ${expectedDay}`].sort(),
    );
  });

  it("keeps already-distinguished rows and disambiguates only the still-equal subset", () => {
    const directory = build(
      [
        item({ session_id: "a", bot: "b1", computer: "p1", label: "Fix", started_at: at(0) }),
        item({ session_id: "b", bot: "b2", computer: "p2", label: "Fix", started_at: at(1) }),
        item({ session_id: "c", bot: "b3", computer: "p3", label: "Fix", started_at: at(2) }),
        item({ session_id: "d", bot: "b4", label: "Other", started_at: at(3) }),
      ],
      {
        botName: (bot) => (bot === "b1" || bot === "b2" ? "Neha" : bot === "b3" ? "Scout" : "Dev"),
        computerName: (computer) => (computer === "p1" ? "pluto" : "Studio"),
      },
    );
    expect(directory.entries.map((entry) => entry.title)).toEqual([
      "Fix · Neha · pluto",
      "Fix · Neha · Studio",
      "Fix · Scout",
      "Other",
    ]);
  });

  it("disambiguates across running and ended conversations and after a common-title lift", () => {
    const mixed = build(
      [
        item({ session_id: "live", bot: "b1", label: "Fix", started_at: at(5), status: "running" }),
        item({
          session_id: "done",
          bot: "b2",
          label: "Fix",
          started_at: at(0),
          status: "exited",
          ended_at: at(4),
        }),
      ],
      { botName: (bot) => (bot === "b1" ? "Neha" : "Scout") },
    );
    expect(mixed.entries.map((entry) => entry.title)).toEqual(["Fix · Neha", "Fix · Scout"]);

    const lifted = build(
      [
        item({ session_id: "a", bot: "b1", thread: "t1", label: "X · same", started_at: at(0) }),
        item({ session_id: "b", bot: "b2", thread: "t1", label: "X · same", started_at: at(1) }),
        item({ session_id: "c", bot: "b3", thread: "t1", label: "X · other", started_at: at(2) }),
      ],
      {
        group: true,
        thread: "t1",
        botName: (bot) => (bot === "b1" ? "Neha" : bot === "b2" ? "Scout" : "Dev"),
      },
    );
    expect(lifted.commonTitle).toBe("X · dsh");
    expect(lifted.entries.map((entry) => entry.title)).toEqual([
      "same · Neha",
      "same · Scout",
      "other",
    ]);
  });
});

describe("coding directory ordering and maps", () => {
  it("orders active groups by thread order, then first start and thread id", () => {
    const items = [
      item({
        session_id: "root",
        agent_session_id: "s-root",
        label: "Root work",
        started_at: at(0),
        status: "running",
        can_stop: true,
      }),
      item({
        session_id: "t1-late",
        thread: "t1",
        agent_session_id: "s-t1-late",
        label: "T1 late",
        started_at: at(10),
        status: "running",
        can_stop: true,
      }),
      item({
        session_id: "t2",
        thread: "t2",
        agent_session_id: "s-t2",
        label: "T2 work",
        started_at: at(50),
        status: "running",
        can_stop: true,
      }),
      item({
        session_id: "t1-early",
        thread: "t1",
        agent_session_id: "s-t1-early",
        label: "T1 early",
        started_at: at(0),
        status: "running",
        can_stop: true,
      }),
      item({
        session_id: "t1-ended",
        thread: "t1",
        agent_session_id: "s-t1-ended",
        label: "T1 ended",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
      }),
    ];
    const options = {
      group: true,
      topicTitle: (thread: string) => (thread === "t1" ? "Images" : null),
    };
    const ordered = build(items, { ...options, threadOrder: ["t2"] });
    expect(ordered.groups.map((group) => group.key)).toEqual(["t2", "", "t1"]);
    expect(ordered.groups.map((group) => group.title)).toEqual([
      "Thread",
      "Chats in this group",
      "Images",
    ]);
    expect(ordered.groups[0]?.entries.map((entry) => entry.focusTurnId)).toEqual(["t2"]);
    expect(ordered.groups[1]?.entries.map((entry) => entry.focusTurnId)).toEqual(["root"]);
    expect(ordered.groups[2]?.entries.map((entry) => entry.focusTurnId)).toEqual([
      "t1-early",
      "t1-late",
    ]);
    expect(ordered.active.map((entry) => entry.focusTurnId)).toEqual([
      "t2",
      "root",
      "t1-early",
      "t1-late",
    ]);
    expect(ordered.ended.map((entry) => entry.focusTurnId)).toEqual(["t1-ended"]);
    expect(ordered.entries.map((entry) => entry.focusTurnId)).toEqual([
      ...ordered.active.map((entry) => entry.focusTurnId),
      "t1-ended",
    ]);
    expect(ordered.title).toBe("coding.directory");
    expect(ordered.byThread.get("t1")?.map((entry) => entry.focusTurnId)).toEqual([
      "t1-early",
      "t1-late",
      "t1-ended",
    ]);
    expect(ordered.byKey.size).toBe(5);

    const natural = build(items, options);
    // Without thread order, the groups sort by first start, then thread id.
    expect(natural.groups.map((group) => group.key)).toEqual(["", "t1", "t2"]);
  });

  it("orders active rows by start with unknown times last, and ended rows by ended time with unknown last", () => {
    const items = [
      item({ session_id: "late", label: "Late", started_at: at(10), status: "running" }),
      item({ session_id: "unknown", label: "Unknown", started_at: undefined, status: "running" }),
      item({ session_id: "same-b", label: "Same B", started_at: at(0), status: "running" }),
      item({ session_id: "same-a", label: "Same A", started_at: at(0), status: "running" }),
      item({
        session_id: "end-old",
        label: "Old end",
        started_at: at(0),
        status: "exited",
        ended_at: at(10),
      }),
      item({
        session_id: "end-new",
        label: "New end",
        started_at: at(0),
        status: "exited",
        ended_at: at(30),
      }),
      item({
        session_id: "end-unknown-b",
        label: "Unknown B",
        started_at: at(0),
        status: "exited",
        ended_at: undefined,
      }),
      item({
        session_id: "end-unknown-a",
        label: "Unknown A",
        started_at: at(0),
        status: "exited",
        ended_at: undefined,
      }),
      item({
        session_id: "end-tie-d",
        label: "Tie D",
        started_at: at(0),
        status: "exited",
        ended_at: at(20),
      }),
      item({
        session_id: "end-tie-c",
        label: "Tie C",
        started_at: at(0),
        status: "exited",
        ended_at: at(20),
      }),
    ];
    const directory = build(items);
    expect(directory.active.map((entry) => entry.focusTurnId)).toEqual([
      "same-a",
      "same-b",
      "late",
      "unknown",
    ]);
    expect(directory.ended.map((entry) => entry.focusTurnId)).toEqual([
      "end-new",
      "end-tie-c",
      "end-tie-d",
      "end-old",
      "end-unknown-a",
      "end-unknown-b",
    ]);
    expect(directory.entries.map((entry) => entry.focusTurnId)).toEqual([
      ...directory.active.map((entry) => entry.focusTurnId),
      ...directory.ended.map((entry) => entry.focusTurnId),
    ]);
  });

  it("keeps a single ungrouped group outside the whole-group scope and filters by thread", () => {
    const items = [
      item({ session_id: "b", thread: "t1", label: "B", started_at: at(1) }),
      item({ session_id: "a", thread: "t1", label: "A", started_at: at(0) }),
    ];
    const threadScope = build(items, { group: true, thread: "t1" });
    expect(threadScope.groups).toHaveLength(1);
    expect(threadScope.groups[0]?.key).toBe("");
    expect(threadScope.groups[0]?.title).toBeNull();
    expect(threadScope.active.map((entry) => entry.focusTurnId)).toEqual(["a", "b"]);

    const dm = build(items.map((row) => item({ ...row, thread: undefined })));
    expect(dm.groups).toHaveLength(1);
    expect(dm.groups[0]?.title).toBeNull();
    expect(dm.commonTitle).toBeNull();
  });
});

describe("message origins", () => {
  it("records every physical turn's origin, keeps the hit turn, and prefers the newer or running hit", () => {
    const items = [
      item({
        session_id: "a-1",
        bot: "b1",
        agent_session_id: "sess-a",
        started_at: at(0),
        status: "exited",
        ended_at: at(10),
        origin_message: "m-old",
        label: "Old work",
        can_stop: false,
      }),
      item({
        session_id: "a-2",
        bot: "b1",
        agent_session_id: "sess-a",
        started_at: at(10),
        status: "running",
        origin_message: "m-new",
        label: "New work",
        can_stop: true,
      }),
      item({
        session_id: "b-1",
        bot: "b2",
        agent_session_id: "sess-b",
        started_at: at(20),
        status: "exited",
        ended_at: at(30),
        origin_message: "m-old",
        label: "Other",
      }),
      item({
        session_id: "c-1",
        bot: "b3",
        agent_session_id: "sess-c",
        started_at: at(0),
        status: "exited",
        ended_at: at(50),
        origin_message: "m-new",
        label: "Excluded later",
      }),
      item({
        session_id: "d-1",
        agent_session_id: "sess-d",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        origin_message: "m-dup",
        label: "Dup",
      }),
      item({
        session_id: "d-2",
        agent_session_id: "sess-d",
        started_at: at(5),
        status: "exited",
        ended_at: at(10),
        origin_message: "m-dup",
        label: "Dup",
      }),
    ];
    const directory = build(items);
    expect(directory.entries.map((entry) => entry.focusTurnId)).toEqual([
      "a-2",
      "c-1",
      "b-1",
      "d-2",
    ]);
    const active = first(directory.active);
    expect(active.focusOriginMessage).toBe("m-new");
    expect(active.endedAt).toBeNull();

    const oldHits = directory.byOrigin.get("m-old") ?? [];
    expect(oldHits.map((hit) => [hit.entry.focusTurnId, hit.focusTurnId])).toEqual([
      ["a-2", "a-1"],
      ["b-1", "b-1"],
    ]);
    const newHits = directory.byOrigin.get("m-new") ?? [];
    expect(newHits.map((hit) => [hit.entry.focusTurnId, hit.focusTurnId])).toEqual([
      ["a-2", "a-2"],
      ["c-1", "c-1"],
    ]);
    const dupHits = directory.byOrigin.get("m-dup") ?? [];
    expect(dupHits).toHaveLength(1);
    expect(dupHits[0]?.focusTurnId).toBe("d-2");
  });

  it("scopes the directory to matching conversations and focuses the hit turn, not the newest turn", () => {
    const items = [
      item({
        session_id: "a-1",
        bot: "b1",
        agent_session_id: "sess-a",
        started_at: at(0),
        status: "exited",
        ended_at: at(10),
        origin_message: "m1",
        label: "Old work",
        can_stop: false,
      }),
      item({
        session_id: "a-2",
        bot: "b1",
        agent_session_id: "sess-a",
        started_at: at(10),
        status: "running",
        origin_message: "m2",
        label: "New work",
        can_stop: true,
      }),
      item({
        session_id: "b-1",
        bot: "b2",
        agent_session_id: "sess-b",
        started_at: at(20),
        status: "exited",
        ended_at: at(30),
        origin_message: "m1",
        label: "Other",
      }),
      item({
        session_id: "c-1",
        bot: "b3",
        agent_session_id: "sess-c",
        started_at: at(0),
        status: "exited",
        ended_at: at(50),
        origin_message: "m-c",
        label: "Excluded later",
      }),
    ];
    const scoped = build(items, { originMessage: "m1" });
    expect(scoped.entries.map((entry) => entry.focusTurnId)).toEqual(["a-1", "b-1"]);
    const hitEntry = first(scoped.entries);
    expect(hitEntry.focusTurnId).toBe("a-1");
    expect(hitEntry.focusIndex).toBe(0);
    expect(hitEntry.focusStartedAt).toBe(Date.parse(at(0)));
    expect(hitEntry.focusOriginMessage).toBe("m1");
    expect(hitEntry.status).toBe("running");
    expect(hitEntry.canStop).toBe(false);
    expect(hitEntry.title).toBe("Old work");
    expect(hitEntry.endedAt).toBeNull();
    expect(scoped.scope).toEqual({ chat: "c1", thread: null, originMessage: "m1" });
    expect(scoped.historyOpenByDefault).toBe(true);
    expect(scoped.title).toBe("coding.directory");
    // The directory still records every physical origin of the conversations
    // it kept, not just the scope's own message.
    expect(
      scoped.byOrigin.get("m1")?.map((hit) => [hit.entry.focusTurnId, hit.focusTurnId]),
    ).toEqual([
      ["a-1", "a-1"],
      ["b-1", "b-1"],
    ]);
    expect(
      scoped.byOrigin.get("m2")?.map((hit) => [hit.entry.focusTurnId, hit.focusTurnId]),
    ).toEqual([["a-1", "a-2"]]);
    expect(scoped.byOrigin.has("m-c")).toBe(false);
  });
});

describe("history disclosure", () => {
  it("opens by default only when ended history exists and the scope has no active work", () => {
    const active = item({
      session_id: "live",
      agent_session_id: "sess-live",
      label: "Live",
      status: "running",
      thread: "t1",
      origin_message: "m1",
    });
    const ended = item({
      session_id: "done",
      agent_session_id: "sess-done",
      label: "Done",
      status: "exited",
      ended_at: at(10),
      thread: "t1",
      origin_message: "m1",
    });
    expect(build([active, ended], { group: true }).historyOpenByDefault).toBe(false);
    expect(build([active, ended]).historyOpenByDefault).toBe(false);
    expect(build([active, ended], { group: true, thread: "t1" }).historyOpenByDefault).toBe(true);
    expect(build([active, ended], { originMessage: "m1" }).historyOpenByDefault).toBe(true);
    expect(build([ended], { group: true }).historyOpenByDefault).toBe(true);
    expect(build([ended]).title).toBe("coding.recent");
    expect(build([active]).historyOpenByDefault).toBe(false);
    expect(build([]).historyOpenByDefault).toBe(false);
  });

  it("omits exited coding rows whose conversation_available is false while keeping true and omitted rows", () => {
    const expired = item({
      session_id: "gone",
      label: "Expired without snapshot",
      status: "exited",
      ended_at: at(5),
      conversation_available: false,
    });
    const durable = item({
      session_id: "kept",
      label: "Durable snapshot",
      status: "exited",
      ended_at: at(10),
      conversation_available: true,
    });
    const legacy = item({
      session_id: "legacy",
      label: "Legacy server row",
      status: "exited",
      ended_at: at(12),
    });
    const dir = build([expired, durable, legacy]);
    expect(dir.entries.map((entry) => entry.focusTurnId)).toEqual(["legacy", "kept"]);
  });

  it("does not truncate exited coding conversations behind more than eight ordinary exited processes", () => {
    const ordinary = Array.from({ length: 10 }, (_, index) =>
      item({
        session_id: `plain-${index}`,
        agent_tool: undefined,
        command: `npm run job-${index}`,
        label: `Job ${index}`,
        status: "exited",
        started_at: at(10 + index),
        ended_at: at(20 + index),
      }),
    );
    const olderCoding = item({
      session_id: "coding-older",
      agent_tool: "dsh",
      label: "Older coding chat",
      status: "exited",
      started_at: at(0),
      ended_at: at(5),
      conversation_available: true,
    });
    const dir = build([...ordinary, olderCoding]);
    expect(dir.entries.map((entry) => entry.focusTurnId)).toEqual(["coding-older"]);
  });
});
