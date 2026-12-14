import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  commandHeadline,
  ENDED_PROCESS_LIMIT,
  listedProcesses,
  processCwd,
  processDetail,
  processDuration,
  processTitle,
  runningProcesses,
  sessionsOf,
  shortCwd,
  watchProcessChanges,
} from "./processes";

type Item = Parameters<typeof processTitle>[0];

function item(overrides: Partial<Item> = {}): Item {
  return {
    session_id: "session-0000000000000001",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: "2026-01-01T00:00:00.000Z",
    can_inspect: true,
    can_stop: true,
    ...overrides,
  };
}

afterEach(() => {
  setLocale("en-US");
});

describe("process list reading", () => {
  it("reads a list answer defensively", () => {
    expect(sessionsOf({ sessions: [item()] })).toHaveLength(1);
    expect(sessionsOf({ sessions: undefined })).toEqual([]);
    expect(sessionsOf(null)).toEqual([]);
    expect(sessionsOf("nonsense")).toEqual([]);
  });

  it("counts only running sessions and keeps a capped run of ended ones", () => {
    const running = item({ session_id: "running", status: "running" });
    const ended = Array.from({ length: ENDED_PROCESS_LIMIT + 3 }, (_, index) =>
      item({ session_id: `ended-${index}`, status: "exited", exit_code: 0 }),
    );
    expect(runningProcesses([running, ...ended])).toEqual([running]);
    const listed = listedProcesses([running, ...ended]);
    expect(listed[0]).toBe(running);
    expect(listed).toHaveLength(1 + ENDED_PROCESS_LIMIT);
    expect(listedProcesses(ended)).toHaveLength(ENDED_PROCESS_LIMIT);
  });
});

describe("process wording", () => {
  it("names a row by its label, then its command's first line, then its session", () => {
    expect(processTitle(item({ label: "Dev server", command: "bun dev" }))).toBe("Dev server");
    expect(processTitle(item({ command: "bun dev --port 4000\nignored" }))).toBe(
      "bun dev --port 4000",
    );
    expect(processTitle(item({ can_inspect: false }))).toBe("Another user's process");
    // The redaction wins before any field is read: a record an older Space
    // left labelled must still read as another User's process.
    expect(
      processTitle(item({ can_inspect: false, label: "Leaked label", command: "leaked" })),
    ).toBe("Another user's process");
    expect(commandHeadline("  npm test  ")).toBe("npm test");
  });

  it("keeps only the last two working-directory segments", () => {
    expect(shortCwd("/workspace/neha/ui")).toBe("…/neha/ui");
    expect(shortCwd("/work")).toBe("/work");
    expect(shortCwd("C:\\Users\\ada\\app")).toBe("…\\ada\\app");
    expect(processCwd(item({ cwd: "/workspace/neha/ui" }))).toBe("…/neha/ui");
    expect(processCwd(item())).toBeNull();
  });

  it("reports uptime for a running session and a code for an ended one", () => {
    const now = Date.parse("2026-01-01T00:05:00.000Z");
    expect(processDuration(item(), now)).toBe("5m 0s");
    expect(processDetail(item(), now)).toBe("5m 0s");
    expect(processDetail(item({ status: "exited", exit_code: 2 }), now)).toBe("Exit code 2");
    expect(processDetail(item({ status: "exited" }), now)).toBeNull();
    expect(processDuration(item({ started_at: undefined }), now)).toBeNull();
  });
});

describe("process change fan-out", () => {
  it("delivers one transport wake to every surface and gives the slot back", () => {
    const commands = { onBackgroundProcessesChanged: null } as unknown as Commands;
    const first = vi.fn();
    const second = vi.fn();
    const stopFirst = watchProcessChanges(commands, first);
    const stopSecond = watchProcessChanges(commands, second);

    commands.onBackgroundProcessesChanged?.("p1");
    expect(first).toHaveBeenCalledWith("p1");
    expect(second).toHaveBeenCalledWith("p1");

    stopFirst();
    commands.onBackgroundProcessesChanged?.("p2");
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenLastCalledWith("p2");

    stopSecond();
    expect(commands.onBackgroundProcessesChanged).toBeNull();
  });
});
