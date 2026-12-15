import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { RunActivity } from "@/shared/api";
import { createRunActivity } from "./runActivity";
import { screenIntentOf } from "./screenIntent";

function runtime() {
  return createRunActivity({
    activeId: () => "chat-1",
    runChatOf: () => "chat-1",
    botOf: () => "bot-1",
    usageOf: () => null,
  });
}

function emptyActivity(): RunActivity {
  return {
    run: "r1",
    bot: "bot-1",
    step: 0,
    actions: [],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };
}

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
});
