import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RunActivity, ToolAction, Usage, WindowPreviewView } from "@/shared/api";
import { createRunActivity } from "./runActivity";
import { failActivity, outcomeFrom, stopActivity } from "./runs";
import { screenIntentOf } from "./screenIntent";

afterEach(() => {
  vi.useRealTimers();
});

function runtime() {
  return createRunActivity({
    activeId: () => "chat-1",
    runChatOf: () => "chat-1",
    botOf: () => "bot-1",
    usageOf: () => null,
  });
}

function emptyActivity(overrides: Partial<RunActivity> = {}): RunActivity {
  return {
    run: "r1",
    bot: "bot-1",
    step: 0,
    actions: [],
    plan: [],
    files: [],
    error: null,
    usage: null,
    ...overrides,
  };
}

function shellAction(overrides: Partial<ToolAction> = {}): ToolAction {
  return {
    action: "a1",
    step: 1,
    tool: "shell",
    server: null,
    computer: null,
    status: "running",
    error: null,
    image: null,
    ...overrides,
  };
}

function preview(
  id: string | null,
  app_name: string,
  updated_at: string,
  window_title?: string,
): WindowPreviewView {
  return {
    ...(id ? { id } : {}),
    app_name,
    ...(window_title ? { window_title } : {}),
    state: "acted",
    updated_at,
  };
}

describe("window previews in Run activity", () => {
  it("replaces the live list, sorts and bounds it, and clears on an empty frame", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    run.setGroupActivities({ r1: emptyActivity() });
    run.noteWindowPreviews("r1", [
      preview("w1", "Notes", "2026-01-01T00:00:01.000Z"),
      preview("w2", "Safari", "2026-01-01T00:00:04.000Z"),
      preview("w1", "Notes", "2026-01-01T00:00:05.000Z", "Inbox"),
      preview("w3", "Mail", "2026-01-01T00:00:03.000Z"),
      preview("w4", "Calendar", "2026-01-01T00:00:02.000Z"),
    ]);
    flush();
    expect(run.activity()?.windowPreviews?.map((item) => item.id)).toEqual([
      "w1",
      "w2",
      "w3",
      "w4",
    ]);
    expect(run.activity()?.windowPreviews?.[0]?.window_title).toBe("Inbox");
    expect(run.groupActivities().r1?.windowPreviews).toEqual(run.activity()?.windowPreviews);

    run.noteWindowPreviews("r1", []);
    flush();
    expect(run.activity()?.windowPreviews).toEqual([]);
    expect(run.groupActivities().r1?.windowPreviews).toEqual([]);
  });

  it("merges a run_show snapshot when a live frame arrived after the request started", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    const live = preview("w1", "Notes", "2026-01-01T00:00:05.000Z", "Live");
    run.noteWindowPreviews("r1", [live]);
    run.restoreWindowPreviews(
      "r1",
      [
        preview("w1", "Notes", "2026-01-01T00:00:01.000Z", "Stale"),
        preview("w2", "Safari", "2026-01-01T00:00:03.000Z"),
      ],
      0,
    );
    flush();
    expect(run.activity()?.windowPreviews).toEqual([
      live,
      preview("w2", "Safari", "2026-01-01T00:00:03.000Z"),
    ]);
  });

  it("a run_show snapshot clears previews evicted while disconnected", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    run.noteWindowPreviews("r1", [preview("w1", "Notes", "2026-01-01T00:00:01.000Z")]);
    run.restoreWindowPreviews("r1", [], run.windowPreviewRevision("r1"));
    flush();
    expect(run.activity()?.windowPreviews).toEqual([]);
  });

  it("clears stamped previews when a Run falls out of the preview LRU", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    run.noteWindowPreviews("r1", [preview("w1", "Notes", "2026-01-01T00:00:01.000Z")]);
    for (let index = 2; index <= 65; index += 1) {
      run.noteWindowPreviews(`r${index}`, [
        preview(`w${index}`, "Notes", "2026-01-01T00:00:01.000Z"),
      ]);
    }
    flush();
    expect(run.activity()?.windowPreviews).toBeUndefined();
  });

  it("stamps future cards and forgets previews with reset or Conversation cleanup", () => {
    const run = runtime();
    const noted = preview("w1", "Notes", "2026-01-01T00:00:01.000Z");
    run.noteWindowPreviews("r1", [noted]);
    expect(run.attachRunState(emptyActivity()).windowPreviews).toEqual([noted]);
    run.clearGroupActivities(["r1"]);
    expect(run.attachRunState(emptyActivity()).windowPreviews).toBeUndefined();

    run.noteWindowPreviews("r1", [noted]);
    run.reset();
    expect(run.attachRunState(emptyActivity()).windowPreviews).toBeUndefined();
  });
});

describe("screen intents in Run activity", () => {
  it("keeps a running screen intent on the followed activity and the group row", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    flush();
    const intent = { kind: "click" as const, point: { x: 10, y: 20 } };
    run.startAction("r1", 1, "a1", "screen_act", null, "c1", intent);
    flush();
    expect(run.activity()?.actions[0]?.screen).toEqual(intent);
    expect(run.groupActivities().r1?.actions[0]?.screen).toEqual(intent);
  });

  it("omits the field when a started action names no screen intent", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    flush();
    run.startAction("r1", 1, "a1", "shell", null, "c1");
    run.startAction("r1", 1, "a2", "screen_act", null, "c1", null);
    flush();
    const actions = run.activity()?.actions ?? [];
    expect(Object.hasOwn(actions[0] ?? {}, "screen")).toBe(false);
    expect(Object.hasOwn(actions[1] ?? {}, "screen")).toBe(false);
  });

  it("keeps the intent when the action finishes and when its stopped row settles", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    flush();
    const intent = { kind: "move" as const, point: { x: 3, y: 4 } };
    run.startAction("r1", 1, "a1", "screen_act", null, "c1", intent);
    flush();

    run.finishAction("r1", 1, "a1", "succeeded", null, null);
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({ status: "succeeded", screen: intent });
    expect(run.groupActivities().r1?.actions[0]).toMatchObject({
      status: "succeeded",
      screen: intent,
    });

    const stopped = run.activity();
    expect(stopped).not.toBeNull();
    run.reset();
    flush();
    run.setStoppedActivity(stopped);
    flush();
    run.finishStoppedAction("r1", 1, "a1", "unknown", "stopped", null);
    flush();
    expect(run.stoppedActivity()?.actions[0]).toMatchObject({ status: "unknown", screen: intent });
  });

  it("merges a replayed intent into a restored running action on both rows", () => {
    const run = runtime();
    const restored = {
      ...emptyActivity(),
      step: 2,
      actions: [
        {
          action: "a1",
          step: 2,
          tool: "screen_act",
          server: null,
          computer: "c1",
          status: "unknown" as const,
          error: null,
          image: null,
        },
      ],
    };
    run.setActivity(restored);
    run.setGroupActivities({ r1: restored });
    flush();
    const intent = { kind: "click" as const, point: { x: 10, y: 20 } };

    // A reopened Chat restored the action without its arguments; the replay
    // carries the arguments and must enrich the known action, not duplicate it.
    run.startAction("r1", 2, "a1", "screen_act", null, "c1", intent);
    flush();
    for (const row of [run.activity(), run.groupActivities().r1]) {
      expect(row?.actions).toHaveLength(1);
      expect(row?.actions[0]).toMatchObject({ action: "a1", status: "running", screen: intent });
    }

    // A replay that names no screen action does not erase what is already
    // shown for this action.
    run.startAction("r1", 2, "a1", "screen_act", null, "c1", null);
    flush();
    expect(run.activity()?.actions[0]?.screen).toEqual(intent);
    expect(run.groupActivities().r1?.actions[0]?.screen).toEqual(intent);
  });

  it("buffers a start seen before follow and forgets it on finish or reset", () => {
    const run = runtime();
    const intent = { kind: "scroll" as const, point: { x: 6, y: 7 } };
    run.rememberActionIntent("r1", "a1", intent);
    expect(run.cachedActionIntent("r1", "a1")).toEqual(intent);
    run.forgetActionIntent("r1", "a1");
    expect(run.cachedActionIntent("r1", "a1")).toBeNull();

    run.rememberActionIntent("r1", "a1", intent);
    run.rememberActionIntent("r1", "a2", { kind: "secret" });
    run.forgetRunIntents("r1");
    expect(run.cachedActionIntent("r1", "a1")).toBeNull();
    expect(run.cachedActionIntent("r1", "a2")).toBeNull();

    run.rememberActionIntent("r1", "a1", intent);
    run.reset();
    expect(run.cachedActionIntent("r1", "a1")).toBeNull();
  });

  it("never synthesizes secret text into an activity action", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    flush();
    const secret = screenIntentOf("screen_act", null, {
      actions: [
        {
          kind: "type_secret",
          entry: "amazon-login",
          field: "password",
          text: "hunter2",
        },
      ],
    });
    expect(secret).toEqual({ kind: "secret" });
    run.startAction("r1", 1, "a1", "screen_act", null, "c1", secret);
    flush();
    run.finishAction("r1", 1, "a1", "succeeded", null, null);
    flush();
    expect(run.activity()?.actions[0]?.screen).toEqual({ kind: "secret" });
    const serialized = JSON.stringify([run.activity(), run.groupActivities()]);
    for (const forbidden of ["amazon-login", "password", "hunter2"]) {
      expect(serialized).not.toContain(forbidden);
    }
  });

  it("never promotes a restart-closed unknown action on a replayed screen intent", () => {
    const marker = "[Service restarted — action result unknown]";
    const intent = { kind: "click" as const, point: { x: 1, y: 2 } };
    const run = runtime();
    run.setActivity(
      emptyActivity({
        actions: [
          shellAction({
            action: "a1",
            tool: "screen_act",
            status: "unknown",
            error: marker,
            screen: intent,
          }),
        ],
      }),
    );
    flush();
    run.startAction("r1", 1, "a1", "screen_act", null, "c1", intent);
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({ status: "unknown", error: marker });
  });
});

describe("live action evidence and Run state", () => {
  it("stores live summary and at, keeps them through updates, and records the result cue", () => {
    const run = runtime();
    const usage: Usage = {
      uncached_input: 1,
      cache_read: 0,
      cache_write: 0,
      output: 2,
      reasoning: 0,
      web_search_requests: 0,
    };
    const initial = emptyActivity({
      completed: true,
      startedAt: "2026-01-01T00:00:00.000Z",
    });
    run.setActivity(initial);
    run.setGroupActivities({ r1: initial });
    flush();
    run.startAction(
      "r1",
      1,
      "a1",
      "shell",
      null,
      "c1",
      null,
      "检查部署",
      "2026-01-01T00:00:01.000Z",
    );
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({
      summary: "检查部署",
      at: "2026-01-01T00:00:01.000Z",
    });
    expect(run.groupActivities().r1?.actions[0]).toMatchObject({
      summary: "检查部署",
      at: "2026-01-01T00:00:01.000Z",
    });

    run.noteStep("r1", 2);
    run.notePlan("r1", [{ title: "整理结果", state: "doing" }]);
    run.noteFile("r1", "f1");
    run.adoptUsage("r1", usage);
    flush();
    for (const row of [run.activity(), run.groupActivities().r1]) {
      expect(row).toMatchObject({
        step: 2,
        files: ["f1"],
        usage,
        completed: true,
        startedAt: "2026-01-01T00:00:00.000Z",
      });
      expect(row?.actions[0]).toMatchObject({
        summary: "检查部署",
        at: "2026-01-01T00:00:01.000Z",
      });
    }

    run.finishAction("r1", 2, "a1", "succeeded", null, null, "exit 1");
    flush();
    for (const row of [run.activity(), run.groupActivities().r1]) {
      expect(row?.actions[0]).toMatchObject({
        action: "a1",
        status: "succeeded",
        summary: "检查部署",
        at: "2026-01-01T00:00:01.000Z",
        resultHint: "exit 1",
      });
      expect(row).toMatchObject({ completed: true, startedAt: "2026-01-01T00:00:00.000Z" });
    }
  });

  it("enriches a restored running action with a replayed summary and event time", () => {
    const run = runtime();
    const restored = emptyActivity({
      actions: [
        shellAction({
          action: "a1",
          status: "unknown",
          summary: undefined,
          at: undefined,
        }),
      ],
    });
    run.setActivity(restored);
    flush();
    run.startAction(
      "r1",
      1,
      "a1",
      "shell",
      null,
      null,
      null,
      "检查配置",
      "2026-01-01T00:00:02.000Z",
    );
    flush();
    expect(run.activity()?.actions).toHaveLength(1);
    expect(run.activity()?.actions[0]).toMatchObject({
      summary: "检查配置",
      at: "2026-01-01T00:00:02.000Z",
    });
    // A later replay never overwrites a summary the page already knows.
    run.startAction("r1", 1, "a1", "shell", null, null, null, "另一件事", null);
    flush();
    expect(run.activity()?.actions[0]?.summary).toBe("检查配置");
  });

  it("preserves the Run's new fields when a failure or stop freezes its work", () => {
    const value = emptyActivity({
      step: 3,
      startedAt: "2026-01-01T00:00:00.000Z",
      subagents: [
        { run: "sub-1", title: "Research", status: "succeeded", at: "2026-01-01T00:00:01.000Z" },
      ],
      actions: [
        shellAction({
          action: "a1",
          step: 3,
          status: "failed",
          error: "boom",
          summary: "检查配置",
          at: "2026-01-01T00:00:02.000Z",
          resultHint: "exit 2",
        }),
      ],
      files: ["f1"],
      plan: [{ title: "整理结果", state: "doing" }],
    });
    const failed = failActivity(value, "r1", "boom");
    expect(failed).toMatchObject({
      failed: true,
      error: "boom",
      startedAt: "2026-01-01T00:00:00.000Z",
      subagents: value.subagents,
      files: ["f1"],
    });
    expect(failed.actions[0]).toMatchObject({
      summary: "检查配置",
      at: "2026-01-01T00:00:02.000Z",
      resultHint: "exit 2",
    });

    const stopped = stopActivity(value, "r1");
    expect(stopped).toMatchObject({
      stopped: true,
      error: null,
      startedAt: "2026-01-01T00:00:00.000Z",
      subagents: value.subagents,
    });
    expect(stopped.actions[0]).toMatchObject({
      summary: "检查配置",
      at: "2026-01-01T00:00:02.000Z",
      resultHint: "exit 2",
    });
  });

  it("carries a Run failure's stable code from its end event into the frozen activity", () => {
    const outcome = outcomeFrom({
      status: "failed",
      error: "I could not answer: the Provider cut the reply at its output limit",
      error_code: "truncated",
    });
    expect(outcome.errorCode).toBe("truncated");

    const failed = failActivity(emptyActivity(), "r1", outcome.error, [], null, outcome.errorCode);
    expect(failed.errorCode).toBe("truncated");
    expect(failed.error).toContain("cut the reply at its output limit");
    expect(failActivity(emptyActivity(), "r1", "boom", [], null, null).errorCode).toBeNull();
    expect(stopActivity({ ...failed, errorCode: "truncated" }, "r1").errorCode).toBeNull();
  });

  it("registers Subagent key nodes on the parent Run and tracks their state", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    run.setGroupActivities({ r1: emptyActivity() });
    flush();
    run.registerSubagent("r1", {
      run: "sub-1",
      title: "Research",
      status: "running",
      at: "2026-01-01T00:00:01.000Z",
      bot: "b2",
    });
    run.registerSubagent("r1", {
      run: "sub-2",
      title: "Builder",
      status: "running",
      at: "2026-01-01T00:00:02.000Z",
    });
    flush();
    for (const row of [run.activity(), run.groupActivities().r1]) {
      expect(row?.subagents).toEqual([
        {
          run: "sub-1",
          title: "Research",
          status: "running",
          at: "2026-01-01T00:00:01.000Z",
          bot: "b2",
        },
        {
          run: "sub-2",
          title: "Builder",
          status: "running",
          at: "2026-01-01T00:00:02.000Z",
        },
      ]);
    }

    run.noteSubagentStatus("sub-1", "succeeded");
    flush();
    for (const row of [run.activity(), run.groupActivities().r1]) {
      expect(row?.subagents?.[0]).toMatchObject({
        run: "sub-1",
        status: "succeeded",
        at: "2026-01-01T00:00:01.000Z",
        bot: "b2",
      });
      expect(row?.subagents).toHaveLength(2);
    }

    // A status for an unknown child, or the same state again, changes nothing.
    run.noteSubagentStatus("missing", "failed");
    run.noteSubagentStatus("sub-1", "succeeded");
    flush();
    expect(run.subagentsOf("r1")).toHaveLength(2);
  });

  it("stamps and attaches the Run's start clock and subagents on a later card", () => {
    const run = runtime();
    run.noteStartedAt("r2", "2026-01-01T00:00:00.000Z");
    run.noteStartedAt("r2", "2026-01-01T00:00:09.000Z");
    run.registerSubagent("r2", {
      run: "sub-9",
      title: "Later",
      status: "succeeded",
      at: "2026-01-01T00:00:03.000Z",
    });
    expect(run.startedAtOf("r2")).toBe("2026-01-01T00:00:00.000Z");
    const attached = run.attachRunState(emptyActivity({ run: "r2" }));
    expect(attached).toMatchObject({
      run: "r2",
      startedAt: "2026-01-01T00:00:00.000Z",
      subagents: [
        { run: "sub-9", title: "Later", status: "succeeded", at: "2026-01-01T00:00:03.000Z" },
      ],
    });

    run.startAction("r2", 1, "a1", "shell", null, null);
    flush();
    expect(run.groupActivities().r2).toMatchObject({
      startedAt: "2026-01-01T00:00:00.000Z",
      subagents: [
        { run: "sub-9", title: "Later", status: "succeeded", at: "2026-01-01T00:00:03.000Z" },
      ],
    });
  });

  it("overwrites the start clock when a resumed Run restarts its count", () => {
    const run = runtime();
    const before = "2026-01-01T00:00:00.000Z";
    const resumed = "2026-01-01T00:05:00.000Z";
    const active = emptyActivity({ run: "r2", startedAt: before });
    run.setActivity(active);
    run.setGroupActivities({ r2: active });
    flush();
    run.noteStartedAt("r2", before);
    run.noteStartedAt("r2", resumed, true);
    flush();
    expect(run.startedAtOf("r2")).toBe(resumed);
    expect(run.activity()?.startedAt).toBe(resumed);
    expect(run.groupActivities().r2?.startedAt).toBe(resumed);
    // A later first-word event still keeps the current clock.
    run.noteStartedAt("r2", "2026-01-01T00:06:00.000Z");
    expect(run.startedAtOf("r2")).toBe(resumed);
  });

  it("clears its internal mappings on reset and when a Conversation lets its Runs go", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    flush();
    run.registerSubagent("r1", { run: "sub-1", title: "Research", status: "running", at: null });
    run.noteStartedAt("r1", "2026-01-01T00:00:00.000Z");
    flush();
    run.clearGroupActivities(["r1"]);
    flush();
    expect(run.subagentsOf("r1")).toEqual([]);
    expect(run.startedAtOf("r1")).toBeNull();

    run.registerSubagent("r1", { run: "sub-2", title: "Builder", status: "running", at: null });
    run.noteStartedAt("r1", "2026-01-01T00:00:05.000Z");
    run.reset();
    flush();
    expect(run.subagentsOf("r1")).toEqual([]);
    expect(run.startedAtOf("r1")).toBeNull();
  });
});

describe("approval waits in Run activity", () => {
  it("marks an action that waited for an approval and keeps the mark through finish", () => {
    const run = runtime();
    run.setActivity(emptyActivity());
    run.setGroupActivities({ r1: emptyActivity() });
    flush();
    run.noteApprovalWait("r1", "a1");
    run.startAction("r1", 1, "a1", "app_act", null, "c1");
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({ action: "a1", waited: true });
    expect(run.groupActivities().r1?.actions[0]).toMatchObject({ action: "a1", waited: true });
    run.finishAction("r1", 1, "a1", "succeeded", null, null);
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({
      action: "a1",
      status: "succeeded",
      waited: true,
    });

    // A replay can deliver the approval after the start; the existing row is
    // marked without waiting for another start event.
    run.startAction("r1", 2, "a2", "app_act", null, "c1");
    flush();
    expect(run.activity()?.actions[1]?.waited).toBeUndefined();
    run.noteApprovalWait("r1", "a2");
    flush();
    expect(run.activity()?.actions[1]?.waited).toBe(true);
    expect(run.groupActivities().r1?.actions[1]?.waited).toBe(true);

    // An action with no approval wait keeps no mark.
    run.startAction("r1", 3, "a3", "app_act", null, "c1");
    flush();
    expect(run.activity()?.actions[2]?.waited).toBeUndefined();

    // A caller that already knows the action waited can pass the mark directly.
    run.startAction("r1", 4, "a4", "app_act", null, "c1", null, null, null, true);
    flush();
    expect(run.activity()?.actions[3]?.waited).toBe(true);
  });
});

describe("active time across waits", () => {
  it("banks the active segment when a Run waits and keeps it through the resume", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:30.000Z"));
    const run = runtime();
    run.noteStartedAt("r2", "2026-01-01T00:00:00.000Z");
    const live = emptyActivity({ run: "r2", startedAt: "2026-01-01T00:00:00.000Z" });
    run.setActivity(live);
    run.setGroupActivities({ r2: live });
    flush();
    expect(run.activeMsOf("r2")).toBe(0);

    // The Run waits for an Approval half a minute in: the segment it worked is
    // banked, a repeated word about the same wait banks nothing again, and the
    // rows carry no bank while the wait's Card takes their place.
    run.noteWaiting("r2");
    run.noteWaiting("r2");
    flush();
    expect(run.activeMsOf("r2")).toBe(30_000);
    for (const row of [run.activity(), run.groupActivities().r2]) {
      expect(row?.activeMs).toBeUndefined();
    }

    // Five minutes later the Run resumes: its clock restarts from the resume,
    // the wait itself stays out of the count, and the rows read the bank.
    vi.setSystemTime(new Date("2026-01-01T00:05:30.000Z"));
    run.noteStartedAt("r2", "2026-01-01T00:05:30.000Z", true);
    flush();
    expect(run.startedAtOf("r2")).toBe("2026-01-01T00:05:30.000Z");
    expect(run.activeMsOf("r2")).toBe(30_000);
    for (const row of [run.activity(), run.groupActivities().r2]) {
      expect(row).toMatchObject({ startedAt: "2026-01-01T00:05:30.000Z", activeMs: 30_000 });
    }

    // A second wait banks only the segment since the resume; the rows keep
    // what they had until that wait ends too.
    vi.setSystemTime(new Date("2026-01-01T00:05:50.000Z"));
    run.noteWaiting("r2");
    flush();
    expect(run.activeMsOf("r2")).toBe(50_000);
    expect(run.activity()?.activeMs).toBe(30_000);
  });

  it("stamps the banked time on a resumed card and clears it with the Run", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:12.000Z"));
    const run = runtime();
    run.noteStartedAt("r2", "2026-01-01T00:00:00.000Z");
    run.noteWaiting("r2");
    expect(run.activeMsOf("r2")).toBe(12_000);
    // A Run the page never saw start has no segment to bank.
    run.noteWaiting("r9");
    expect(run.activeMsOf("r9")).toBe(0);
    // A card built while the Run waits, such as a restored or re-followed Run,
    // carries the start but no bank; the resume stamps the bank onto it.
    expect(run.attachRunState(emptyActivity({ run: "r2" }))).toMatchObject({
      startedAt: "2026-01-01T00:00:00.000Z",
    });
    expect(run.attachRunState(emptyActivity({ run: "r2" })).activeMs).toBeUndefined();
    vi.setSystemTime(new Date("2026-01-01T00:00:40.000Z"));
    run.noteStartedAt("r2", "2026-01-01T00:00:40.000Z", true);
    expect(run.attachRunState(emptyActivity({ run: "r2" }))).toMatchObject({
      startedAt: "2026-01-01T00:00:40.000Z",
      activeMs: 12_000,
    });

    run.clearGroupActivities(["r2"]);
    expect(run.activeMsOf("r2")).toBe(0);
    expect(run.startedAtOf("r2")).toBeNull();
    // The cleared Run waits again from a fresh start and banks only that.
    run.noteStartedAt("r2", "2026-01-01T00:00:00.000Z");
    vi.setSystemTime(new Date("2026-01-01T00:00:08.000Z"));
    run.noteWaiting("r2");
    expect(run.activeMsOf("r2")).toBe(8_000);

    run.reset();
    expect(run.activeMsOf("r2")).toBe(0);
    expect(run.startedAtOf("r2")).toBeNull();
  });

  it("restarts the segment when a start word names a Run whose wait ended unseen", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:20.000Z"));
    const run = runtime();
    run.noteStartedAt("r2", "2026-01-01T00:00:00.000Z");
    run.noteWaiting("r2");
    expect(run.activeMsOf("r2")).toBe(20_000);
    // A Run that still works keeps the start the page recorded.
    run.noteStartedAt("r3", "2026-01-01T00:00:05.000Z");
    vi.setSystemTime(new Date("2026-01-01T00:00:30.000Z"));
    run.noteStartedAt("r3", new Date().toISOString());
    expect(run.startedAtOf("r3")).toBe("2026-01-01T00:00:05.000Z");

    // The waited Run is followed while it works again and no resume was seen:
    // the start word restarts its segment, and the banked time stays.
    run.noteStartedAt("r2", new Date().toISOString());
    expect(run.startedAtOf("r2")).toBe("2026-01-01T00:00:30.000Z");
    expect(run.activeMsOf("r2")).toBe(20_000);
    vi.setSystemTime(new Date("2026-01-01T00:00:40.000Z"));
    run.noteWaiting("r2");
    expect(run.activeMsOf("r2")).toBe(30_000);
  });
});

describe("restart-closed unknown actions", () => {
  it("keeps the restart marker on live and stopped unknown finishes", () => {
    const marker = "[Service restarted — action result unknown]";
    const run = runtime();
    run.setActivity(emptyActivity({ actions: [shellAction()] }));
    run.setGroupActivities({ r1: emptyActivity({ actions: [shellAction()] }) });
    run.finishAction("r1", 1, "a1", "unknown", marker, null);
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({ status: "unknown", error: marker });
    expect(run.groupActivities().r1?.actions[0]).toMatchObject({
      status: "unknown",
      error: marker,
    });

    run.setStoppedActivity(emptyActivity({ actions: [shellAction()] }));
    run.finishStoppedAction("r1", 1, "a1", "unknown", marker, null);
    flush();
    expect(run.stoppedActivity()?.actions[0]).toMatchObject({
      status: "unknown",
      error: marker,
    });

    // Non-unknown finishes still clear any earlier error.
    run.finishAction("r1", 1, "a1", "succeeded", marker, null);
    flush();
    expect(run.activity()?.actions[0]).toMatchObject({ status: "succeeded", error: null });
  });
});

describe("Acting User on Run activity", () => {
  it("stamps the Acting User and retires a stopped Thread row through its Thread fallback", () => {
    const run = createRunActivity({
      activeId: () => "g1",
      runChatOf: () => "g1",
      runThreadOf: () => undefined,
      botOf: () => "bot-1",
      actingOf: () => "u1",
      usageOf: () => null,
    });
    expect(run.attachRunState(emptyActivity({ stopped: true })).acting).toBe("u1");

    run.noteThreadStopped("r1", emptyActivity({ stopped: true, threadId: "t1" }));
    flush();
    expect(run.threadStopped("g1", "t1")?.acting).toBe("u1");

    run.retireThreadStopped("r1", "t1");
    flush();
    expect(run.threadStopped("g1", "t1")).toBeNull();
  });
});

describe("stopped Thread rows", () => {
  it("keeps a stopped row with work over a later empty queued Run's row", () => {
    const run = runtime();
    run.noteThreadStopped(
      "r1",
      emptyActivity({
        run: "r1",
        step: 1,
        actions: [shellAction({ status: "unknown" })],
        stopped: true,
        threadId: "t1",
      }),
    );
    flush();
    run.noteThreadStopped("r2", emptyActivity({ run: "r2", stopped: true, threadId: "t1" }));
    flush();
    expect(run.threadStopped("chat-1", "t1")?.run).toBe("r1");
    expect(run.threadStopped("chat-1", "t1")?.actions).toHaveLength(1);
  });
});
