import { createMemo, createRoot, flush } from "solid-js";
import { describe, expect, it } from "vitest";

import { createRunRegistry, MAX_THREAD_CACHE } from "./runRegistry";

describe("RunRegistry thread tracking and bounds", () => {
  it("clears rootRuns only when a Run moves to a different Thread", () => {
    const registry = createRunRegistry();
    registry.noteRootRun("r1");
    expect(registry.isRootRun("r1")).toBe(true);

    // Initial thread assignment preserves rootRuns.
    registry.setThread("r1", "t1", "g1");
    expect(registry.threadOf("r1")).toBe("t1");
    expect(registry.isRootRun("r1")).toBe(true);

    // Re-setting the same thread preserves rootRuns.
    registry.setThread("r1", "t1", "g1");
    expect(registry.isRootRun("r1")).toBe(true);

    // Moving to a different thread clears stale rootRuns.
    registry.setThread("r1", "t2", "g1");
    expect(registry.threadOf("r1")).toBe("t2");
    expect(registry.isRootRun("r1")).toBe(false);
  });

  it("sweeps runThreadChats and messageChats on forgetConversation even without runChats", () => {
    const registry = createRunRegistry();
    // Thread cached without noteRun (no entry in runChats).
    registry.setThread("r-group", "t1", "g1");
    registry.noteRootRun("r-group");
    registry.noteMessageThread("m1", "t1", "g1");
    registry.setThread("r-other", "t2", "g2");
    registry.noteMessageThread("m2", "t2", "g2");

    expect(registry.hasChat("r-group")).toBe(false);
    registry.forgetConversation("g1");

    expect(registry.threadOf("r-group")).toBeUndefined();
    expect(registry.isRootRun("r-group")).toBe(false);
    expect(registry.threadOfMessage("m1")).toBeUndefined();
    expect(registry.threadOf("r-other")).toBe("t2");
    expect(registry.threadOfMessage("m2")).toBe("t2");
  });

  it("caps runThreads and messageThreads in FIFO order without evicting live runChats", () => {
    const registry = createRunRegistry();
    registry.noteRun("r-0", "g1", "b1");
    registry.noteRootRun("r-0");

    for (let i = 0; i <= MAX_THREAD_CACHE; i++) {
      registry.setThread(`r-${i}`, `t-${i}`, "g1");
      registry.noteMessageThread(`m-${i}`, `t-${i}`, "g1");
    }

    // Oldest entry evicted from thread/root caches, but live runChats stays intact.
    expect(registry.threadOf("r-0")).toBeUndefined();
    expect(registry.isRootRun("r-0")).toBe(false);
    expect(registry.chatOf("r-0")).toBe("g1");
    expect(registry.threadOfMessage("m-0")).toBeUndefined();

    // Newest entry remains cached.
    expect(registry.threadOf(`r-${MAX_THREAD_CACHE}`)).toBe(`t-${MAX_THREAD_CACHE}`);
    expect(registry.threadOfMessage(`m-${MAX_THREAD_CACHE}`)).toBe(`t-${MAX_THREAD_CACHE}`);
  });

  it("tracks review contexts from live run origins and clears them on forget", () => {
    const registry = createRunRegistry();
    registry.noteRun("r-wake", "c1", "b1");
    registry.noteRunContext?.("r-wake", "process_event", false);
    expect(registry.reviewContextOf?.("r-wake")).toBe("process_wake");
    registry.markExternalTaint?.("r-wake");
    expect(registry.reviewContextOf?.("r-wake")).toBe("process_wake_external");

    registry.noteRun("r-wake-ext", "c1", "b1");
    registry.noteRunContext?.("r-wake-ext", "process_event", true);
    expect(registry.reviewContextOf?.("r-wake-ext")).toBe("process_wake_external");

    registry.noteRun("r-auto", "c1", "b1");
    registry.noteRunContext?.("r-auto", "automation", false);
    expect(registry.reviewContextOf?.("r-auto")).toBe("automation");
    registry.markExternalTaint?.("r-auto");
    expect(registry.reviewContextOf?.("r-auto")).toBe("automation_external");

    registry.noteRun("r-user", "c1", "b1");
    registry.noteRunContext?.("r-user", "user", false);
    expect(registry.reviewContextOf?.("r-user")).toBeUndefined();
    expect(registry.originOf?.("r-user")).toBe("user");
    registry.markExternalTaint?.("r-user");
    expect(registry.reviewContextOf?.("r-user")).toBe("external_content");

    registry.forgetRun("r-wake");
    expect(registry.reviewContextOf?.("r-wake")).toBeUndefined();
    expect(registry.originOf?.("r-wake")).toBeUndefined();
    registry.forgetConversation("c1");
    expect(registry.reviewContextOf?.("r-wake-ext")).toBeUndefined();
    expect(registry.reviewContextOf?.("r-auto")).toBeUndefined();
  });

  it("tracks a Run's Acting User and clears it with the Run or its Conversation", () => {
    const registry = createRunRegistry();
    registry.noteActing("r1", "u1");
    expect(registry.actingOf("r1")).toBe("u1");
    registry.noteActing("r1", "u2");
    expect(registry.actingOf("r1")).toBe("u2");
    registry.noteActing("r-empty", null);
    registry.noteActing("r-empty", "");
    expect(registry.actingOf("r-empty")).toBeUndefined();

    registry.noteRun("r1", "c1", "b1");
    registry.forgetRun("r1");
    expect(registry.actingOf("r1")).toBeUndefined();

    registry.noteActing("r2", "u1");
    registry.noteRun("r2", "c1", "b1");
    registry.forgetConversation("c1");
    expect(registry.actingOf("r2")).toBeUndefined();
  });

  it("never downgrades an external taint when a later context update omits it", () => {
    const registry = createRunRegistry();
    registry.noteRunContext?.("r-auto", "automation", true);
    expect(registry.reviewContextOf?.("r-auto")).toBe("automation_external");
    // applyRunView and other refreshes write the origin without repeating the
    // taint; the approval context must keep the external warning.
    registry.noteRunContext?.("r-auto", "automation");
    expect(registry.reviewContextOf?.("r-auto")).toBe("automation_external");
    registry.noteRunContext?.("r-auto", "automation", false);
    expect(registry.reviewContextOf?.("r-auto")).toBe("automation_external");

    registry.noteRunContext?.("r-wake", "process_event", true);
    registry.noteRunContext?.("r-wake", "process_event");
    expect(registry.reviewContextOf?.("r-wake")).toBe("process_wake_external");

    registry.noteRunContext?.("r-user", "user", true);
    registry.noteRunContext?.("r-user", "user");
    expect(registry.reviewContextOf?.("r-user")).toBe("external_content");
  });

  it("makes subagent and origin lookups reactive and bumps on conversation clear", () => {
    const registry = createRunRegistry();
    registry.noteRun("r1", "c1", "b1");
    registry.noteRunContext?.("r1", "user", false);
    let subagent!: () => boolean;
    let origin!: () => string | undefined;
    const dispose = createRoot((end) => {
      subagent = createMemo(() => registry.isSubagent("r1"));
      origin = createMemo(() => registry.originOf?.("r1"));
      return end;
    });
    expect(subagent()).toBe(false);
    expect(origin()).toBe("user");
    registry.markSubagent("r1");
    flush();
    expect(subagent()).toBe(true);
    registry.forgetConversation("c1");
    flush();
    expect(origin()).toBeUndefined();
    expect(subagent()).toBe(false);
    dispose();

    let secondOrigin!: () => string | undefined;
    const disposeSecond = createRoot((end) => {
      secondOrigin = createMemo(() => registry.originOf?.("r2"));
      return end;
    });
    registry.noteRun("r2", "c2", "b1");
    registry.noteRunContext?.("r2", "automation", false);
    flush();
    expect(secondOrigin()).toBe("automation");
    registry.clear();
    flush();
    expect(secondOrigin()).toBeUndefined();
    disposeSecond();
  });
});
