import { createRoot, createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Commands, Computer } from "@/shared/api";
import type { ScreenState } from "../model/screen";
import { createScreenRecovery } from "./screenRecovery";

const hostedComputer: Computer = {
  id: "c1",
  owner: "u1",
  kind: "hosted",
  online: true,
  working_dir: "/workspace",
  name: "Workbox",
  sharing: "exclusive",
  space: false,
  screen: true,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
  sandboxed: true,
};

const hostedCapability = {
  hosted_computers: true,
  limit: 2,
  used: 1,
  space_limit: 4,
  space_used: 1,
  always_on: false,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function setupRecovery(options: {
  initialState?: ScreenState;
  commands: Commands;
  onRestartSucceeded?: () => void;
}) {
  return createRoot((dispose) => {
    const [state, setState] = createSignal<ScreenState>(options.initialState ?? "starting");
    const recovery = createScreenRecovery({
      props: {
        computer: hostedComputer,
        commands: options.commands,
        accountId: "u1",
        status: "idle",
        computerCapability: hostedCapability,
      },
      state,
      readOnly: () => false,
      onRestartSucceeded: options.onRestartSucceeded ?? (() => {}),
    });
    return { recovery, setState, dispose };
  });
}

describe("createScreenRecovery", () => {
  it("counts consecutive retryable failures and clears them on live or target change", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { recovery, setState, dispose } = setupRecovery({
      commands: { command: vi.fn(async () => ({})) } as unknown as Commands,
    });
    try {
      recovery.beginConnection("b1", "c1");
      setState("failed");
      recovery.recordState("failed", "closed", hostedComputer, 0);
      flush();
      expect(recovery.consecutiveFailures()).toBe(1);
      expect(recovery.repeatedEligible()).toBe(false);

      recovery.beginConnection("b1", "c1");
      setState("failed");
      recovery.recordState("failed", "closed", hostedComputer, 1);
      flush();
      expect(recovery.consecutiveFailures()).toBe(2);
      expect(recovery.repeatedEligible()).toBe(true);
      expect(recovery.showRestart()).toBe(true);

      // Switching target resets the counter.
      recovery.beginConnection("b2", "c2");
      flush();
      expect(recovery.consecutiveFailures()).toBe(0);

      // Reaching live clears the counter too.
      setState("failed");
      recovery.recordState("failed", "closed", hostedComputer, 0);
      flush();
      expect(recovery.consecutiveFailures()).toBe(1);
      setState("live");
      recovery.recordState("live", undefined, hostedComputer, 0);
      flush();
      expect(recovery.consecutiveFailures()).toBe(0);
      expect(recovery.failure()).toBeNull();
    } finally {
      dispose();
      warn.mockRestore();
    }
  });

  it("stops immediately when no background processes are running and triggers retry", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const onRestartSucceeded = vi.fn();
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      return {};
    });
    const { recovery, setState, dispose } = setupRecovery({
      initialState: "failed",
      commands: { command } as unknown as Commands,
      onRestartSucceeded,
    });
    try {
      recovery.beginConnection("b1", "c1");
      recovery.recordState("failed", "closed", hostedComputer, 0);
      recovery.beginConnection("b1", "c1");
      recovery.recordState("failed", "closed", hostedComputer, 1);
      setState("failed");

      await recovery.beginRestart();

      expect(command).toHaveBeenCalledWith("background_process_list", { computer: "c1" });
      expect(command).toHaveBeenCalledWith("computer_stop", { computer: "c1" });
      expect(onRestartSucceeded).toHaveBeenCalledTimes(1);
      expect(recovery.consecutiveFailures()).toBe(0);
      expect(recovery.restartPhase()).toBe("idle");
    } finally {
      dispose();
      warn.mockRestore();
    }
  });

  it("asks confirmation when background processes exist and drops stale checks after reset", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const listCheck = deferred<{ sessions: Array<{ status: string }> }>();
    const onRestartSucceeded = vi.fn();
    const command = vi.fn((name: string) => {
      if (name === "background_process_list") return listCheck.promise;
      return Promise.resolve({});
    });
    const { recovery, dispose } = setupRecovery({
      initialState: "failed",
      commands: { command } as unknown as Commands,
      onRestartSucceeded,
    });
    try {
      const pending = recovery.beginRestart();
      flush();
      expect(recovery.restartPhase()).toBe("checking");

      // Concurrent beginRestart while checking is ignored.
      await recovery.beginRestart();
      expect(command).toHaveBeenCalledTimes(1);

      listCheck.resolve({ sessions: [{ status: "running" }, { status: "exited" }] });
      await pending;
      flush();

      expect(recovery.restartPhase()).toBe("confirm");
      expect(recovery.confirmCount()).toBe(1);

      recovery.cancelRestartConfirm();
      flush();
      expect(recovery.restartPhase()).toBe("idle");
      expect(recovery.confirmCount()).toBeNull();

      // Confirming after cancel does nothing.
      await recovery.confirmRestart();
      expect(onRestartSucceeded).not.toHaveBeenCalled();
    } finally {
      dispose();
      warn.mockRestore();
    }
  });

  it("surfaces a stop failure and clears restarting state", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      throw new Error("boom");
    });
    const { recovery, dispose } = setupRecovery({
      initialState: "failed",
      commands: { command } as unknown as Commands,
    });
    try {
      await recovery.beginRestart();
      expect(recovery.restartPhase()).toBe("idle");
      expect(recovery.restartError()).toBeTruthy();
    } finally {
      dispose();
    }
  });

  it("ignores stale in-flight process checks and stop calls settled after reset without clearing newer locks", async () => {
    const check1 = deferred<{ sessions: Array<{ status: string }> }>();
    const check2 = deferred<{ sessions: Array<{ status: string }> }>();
    const stop1 = deferred<Record<string, never>>();
    const stop2 = deferred<Record<string, never>>();
    let listCalls = 0;
    let stopCalls = 0;
    const onRestartSucceeded = vi.fn();
    const command = vi.fn((name: string) => {
      if (name === "background_process_list") {
        listCalls += 1;
        return listCalls === 1 ? check1.promise : check2.promise;
      }
      if (name === "computer_stop") {
        stopCalls += 1;
        return stopCalls === 1 ? stop1.promise : stop2.promise;
      }
      return Promise.resolve({});
    });
    const { recovery, dispose } = setupRecovery({
      initialState: "failed",
      commands: { command } as unknown as Commands,
      onRestartSucceeded,
    });
    try {
      // 1. Reset while background_process_list is in-flight, start a second check,
      //    then settle the stale first check: it must not clear the second lock or advance phase.
      const firstCheck = recovery.beginRestart();
      flush();
      expect(recovery.restartPhase()).toBe("checking");

      recovery.reset();
      flush();
      expect(recovery.restartPhase()).toBe("idle");

      const secondCheck = recovery.beginRestart();
      flush();
      expect(recovery.restartPhase()).toBe("checking");

      check1.resolve({ sessions: [{ status: "running" }] });
      await firstCheck;
      flush();
      expect(recovery.restartPhase()).toBe("checking");
      // Lock from secondCheck is still intact, so a concurrent call does not issue a 3rd list check.
      await recovery.beginRestart();
      expect(listCalls).toBe(2);

      // Let secondCheck resolve with 0 processes -> enters computer_stop (stop1).
      check2.resolve({ sessions: [] });
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(recovery.restartPhase()).toBe("restarting");
      expect(stopCalls).toBe(1);

      // 2. Reset while computer_stop is in-flight, start a fresh restart into stop2,
      //    then settle stale stop1 (reject) and verify stop2's lock and phase stay intact.
      recovery.reset();
      flush();
      expect(recovery.restartPhase()).toBe("idle");

      // Next check resolves immediately with 0 processes -> enters stop2.
      command.mockImplementation((name: string) => {
        if (name === "background_process_list") return Promise.resolve({ sessions: [] });
        if (name === "computer_stop") {
          stopCalls += 1;
          return stop2.promise;
        }
        return Promise.resolve({});
      });
      const thirdRestart = recovery.beginRestart();
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(recovery.restartPhase()).toBe("restarting");
      expect(stopCalls).toBe(2);

      stop1.reject(new Error("stale stop error"));
      await secondCheck;
      flush();
      expect(recovery.restartPhase()).toBe("restarting");
      expect(recovery.restartError()).toBeNull();
      expect(onRestartSucceeded).not.toHaveBeenCalled();

      // Lock from stop2 is still intact: concurrent beginRestart cannot start another stop.
      await recovery.beginRestart();
      expect(stopCalls).toBe(2);

      stop2.resolve({});
      await thirdRestart;
      flush();
      expect(onRestartSucceeded).toHaveBeenCalledTimes(1);
      expect(recovery.restartPhase()).toBe("idle");
    } finally {
      dispose();
    }
  });
});
