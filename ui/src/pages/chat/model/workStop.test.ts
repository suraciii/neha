import { describe, expect, it, vi } from "vitest";
import type { BackgroundWorkItem } from "./workStop";
import { createWorkStopController, type WorkStopOptions } from "./workStop";

function item(subagent: string, overrides: Partial<BackgroundWorkItem> = {}): BackgroundWorkItem {
  return {
    subagent,
    title: "Research",
    status: "running",
    run: `run-${subagent}`,
    can_stop: true,
    ...overrides,
  };
}

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function options(overrides: Partial<WorkStopOptions> = {}): WorkStopOptions {
  return {
    stopSubagent: vi.fn(async () => ({ status: "cancelled", runs: [] })),
    scopeKey: () => "h1",
    background: () => [],
    mainRuns: () => [],
    stopMain: vi.fn(async () => true),
    refresh: vi.fn(async () => []),
    ...overrides,
  };
}

describe("work stop controller", () => {
  it("stops the click-time snapshot after the main cascade and ignores new work", async () => {
    const snap = [item("s1"), item("s2", { status: "queued" }), item("s3", { can_stop: false })];
    const calls: string[] = [];
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockResolvedValueOnce([item("s1"), item("sNew")])
      .mockResolvedValueOnce([]);
    const stopSubagent = vi.fn(async (subagent: string) => {
      calls.push(subagent);
      return { status: "cancelled", runs: [] };
    });
    const opts = options({
      background: () => snap,
      mainRuns: () => ["main"],
      stopMain: vi.fn(async (run: string) => {
        calls.push(`main:${run}`);
        return true;
      }),
      refresh,
      stopSubagent,
    });
    const work = createWorkStopController(opts);
    await work.stop();
    expect(calls).toEqual(["main:main", "s1"]);
    expect(stopSubagent).not.toHaveBeenCalledWith("s2");
    expect(stopSubagent).not.toHaveBeenCalledWith("s3");
    expect(stopSubagent).not.toHaveBeenCalledWith("sNew");
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(work.stopping()).toBe(false);
    expect(work.error()).toBeNull();
  });

  it("refreshes an unknown permission and acts only on confirmed work", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockResolvedValueOnce([
        item("allowed", { can_stop: true }),
        item("denied", { can_stop: false }),
      ])
      .mockResolvedValueOnce([]);
    const work = createWorkStopController(
      options({
        background: () => [
          item("allowed", { can_stop: undefined }),
          item("denied", { can_stop: undefined }),
          item("explicitly-denied", { can_stop: false }),
        ],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(stopSubagent).toHaveBeenCalledTimes(1);
    expect(stopSubagent).toHaveBeenCalledWith("allowed");
    expect(work.error()).toBeNull();
  });

  it("does not widen permission when the confirming refresh fails", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const work = createWorkStopController(
      options({
        background: () => [item("unknown", { can_stop: undefined })],
        refresh: vi.fn(async () => {
          throw new Error("offline");
        }),
        stopSubagent,
      }),
    );
    await work.stop();
    expect(stopSubagent).not.toHaveBeenCalled();
    expect(work.stopping()).toBe(false);
    expect(work.error()).toBeNull();
  });

  it("keeps confirmed items when a mixed snapshot's confirming refresh fails", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce([]);
    const work = createWorkStopController(
      options({
        background: () => [
          item("confirmed", { can_stop: true }),
          item("unknown", { can_stop: undefined }),
        ],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(stopSubagent).toHaveBeenCalledTimes(1);
    expect(stopSubagent).toHaveBeenCalledWith("confirmed");
    expect(stopSubagent).not.toHaveBeenCalledWith("unknown");
    expect(work.stopping()).toBe(false);
    expect(work.error()).toBeNull();
  });

  it("reports a partial failure and retries only the failed snapshot item", async () => {
    const stopSubagent = vi
      .fn<WorkStopOptions["stopSubagent"]>()
      .mockResolvedValueOnce({ status: "cancelled", runs: [] })
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValueOnce({ status: "cancelled", runs: [] });
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockResolvedValueOnce([item("b")])
      .mockResolvedValueOnce([item("b"), item("new")])
      .mockResolvedValueOnce([]);
    const work = createWorkStopController(
      options({
        background: () => [item("a"), item("b")],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(work.error()).toBe("partial");
    expect(stopSubagent.mock.calls.map(([id]) => id)).toEqual(["a", "b"]);

    await work.retry();
    expect(work.error()).toBeNull();
    expect(stopSubagent.mock.calls.map(([id]) => id)).toEqual(["a", "b", "b"]);
    expect(stopSubagent).not.toHaveBeenCalledWith("new");
  });

  it("retries a failed main stop and clears the error once it succeeds", async () => {
    const stopMain = vi
      .fn<WorkStopOptions["stopMain"]>()
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true);
    const work = createWorkStopController(
      options({
        mainRuns: () => ["main"],
        stopMain,
        refresh: vi.fn(async () => []),
      }),
    );
    await work.stop();
    expect(stopMain).toHaveBeenCalledWith("main");
    expect(work.error()).toBe("failed");
    await work.retry();
    expect(stopMain).toHaveBeenCalledTimes(2);
    expect(work.error()).toBeNull();
  });

  it("ignores a response after the reader switches scope", async () => {
    let scope = "h1";
    const gate = deferred<boolean>();
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi.fn(async () => []);
    const work = createWorkStopController(
      options({
        scopeKey: () => scope,
        background: () => [item("s1")],
        mainRuns: () => ["main"],
        stopMain: () => gate.promise,
        refresh,
        stopSubagent,
      }),
    );
    const stopping = work.stop();
    await vi.waitFor(() => expect(work.stopping()).toBe(true));
    scope = "h2";
    expect(work.stopping()).toBe(false);
    gate.resolve(true);
    await stopping;
    expect(stopSubagent).not.toHaveBeenCalled();
    expect(refresh).not.toHaveBeenCalled();
    expect(work.error()).toBeNull();
    expect(work.stopping()).toBe(false);
  });

  it("ignores duplicate Stop while a stop is in flight and clears stopping on refusal", async () => {
    const gate = deferred<boolean>();
    const stopMain = vi.fn(() => gate.promise);
    const work = createWorkStopController(
      options({
        mainRuns: () => ["main"],
        stopMain,
        refresh: vi.fn(async () => []),
      }),
    );
    const first = work.stop();
    await work.stop();
    expect(stopMain).toHaveBeenCalledTimes(1);
    gate.resolve(false);
    await first;
    expect(work.stopping()).toBe(false);
    expect(work.error()).toBe("failed");
  });

  it("treats explicitly non-stoppable work as finished rather than failed", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi.fn(async () => []);
    const work = createWorkStopController(
      options({
        background: () => [item("denied", { can_stop: false })],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(refresh).not.toHaveBeenCalled();
    expect(stopSubagent).not.toHaveBeenCalled();
    expect(work.error()).toBeNull();
  });

  it("keeps attempted work retryable when the final read cannot confirm it", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockResolvedValueOnce([item("a")])
      .mockResolvedValueOnce([item("a")])
      .mockResolvedValueOnce([]);
    const work = createWorkStopController(
      options({
        background: () => [item("a")],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(work.error()).toBe("failed");
    await work.retry();
    expect(work.error()).toBeNull();
    expect(stopSubagent).toHaveBeenCalledTimes(2);
  });

  it("keeps attempted work retryable when the final read itself fails", async () => {
    const stopSubagent = vi.fn(async () => ({ status: "cancelled", runs: [] }));
    const refresh = vi
      .fn<WorkStopOptions["refresh"]>()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce([]);
    const work = createWorkStopController(
      options({
        background: () => [item("a")],
        refresh,
        stopSubagent,
      }),
    );
    await work.stop();
    expect(work.error()).toBe("failed");
    await work.retry();
    expect(work.error()).toBeNull();
    expect(stopSubagent).toHaveBeenCalledTimes(1);
  });
});
