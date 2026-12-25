import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Computer } from "@/shared/api";
import { createQueueSettle, onlineLocalComputer, queueHintKind } from "./queueHint";

function computer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/work",
    name: "Studio",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: false,
    path_style: "posix",
    ...overrides,
  } as Computer;
}

const base = {
  live: true,
  settled: true,
  botOwner: true,
  queueExhausted: false,
  local: null as Computer | null,
  narrow: false,
  canOpenBotComputer: true,
  canOpenComputers: true,
};

afterEach(() => {
  vi.useRealTimers();
});

describe("queueHintKind", () => {
  it("waits until a live queue settles and lets a non-owner leave", () => {
    expect(queueHintKind({ ...base, settled: false })).toBeNull();
    expect(queueHintKind({ ...base, botOwner: false })).toBe("leave");
  });

  it("offers the Local Computer switch to an owner who has one online", () => {
    const local = computer();
    expect(queueHintKind({ ...base, local })).toBe("useLocal");
    expect(queueHintKind({ ...base, local, canOpenBotComputer: false })).toBe("leave");
    // A failed Run never falls back to the leave promise.
    expect(
      queueHintKind({
        ...base,
        live: false,
        queueExhausted: true,
        local,
        canOpenBotComputer: false,
      }),
    ).toBeNull();
  });

  it("offers to add a Local Computer on desktop only", () => {
    expect(queueHintKind(base)).toBe("addLocal");
    expect(queueHintKind({ ...base, canOpenComputers: false })).toBe("leave");
    expect(queueHintKind({ ...base, narrow: true })).toBe("leave");
    // A failed Run hides the hint when its next step is unavailable.
    expect(
      queueHintKind({ ...base, live: false, queueExhausted: true, canOpenComputers: false }),
    ).toBeNull();
    expect(queueHintKind({ ...base, live: false, queueExhausted: true, narrow: true })).toBeNull();
  });

  it("shows a failed Run's next step only for a queue-exhausted failure", () => {
    const local = computer();
    expect(queueHintKind({ ...base, live: false, queueExhausted: true, local })).toBe("useLocal");
    expect(queueHintKind({ ...base, live: false, queueExhausted: true })).toBe("addLocal");
    expect(queueHintKind({ ...base, live: false, queueExhausted: false, local })).toBeNull();
    expect(
      queueHintKind({ ...base, live: false, queueExhausted: true, botOwner: false, local }),
    ).toBeNull();
  });
});

describe("onlineLocalComputer", () => {
  it("selects only the viewer's own online, paired Local Computer", () => {
    const mine = computer({ id: "l1" });
    const computers = [
      computer({ id: "offline", online: false }),
      computer({ id: "other", owner: "u2" }),
      computer({ id: "hosted", kind: "hosted", online: true }),
      computer({ id: "unpaired", paired: false }),
      mine,
    ];
    expect(onlineLocalComputer(computers, "u1")).toBe(mine);
    expect(onlineLocalComputer(computers, "u2")).not.toBe(mine);
    expect(onlineLocalComputer(undefined, "u1")).toBeNull();
    expect(onlineLocalComputer(computers, undefined)).toBeNull();
  });

  it("excludes Local Computers blocked on a required update", () => {
    const computers = [
      computer({ id: "required", update_status: "update_required" }),
      computer({ id: "outdated", update_status: "space_outdated" }),
      computer({ id: "available", update_status: "update_available" }),
    ];
    expect(onlineLocalComputer(computers, "u1")?.id).toBe("available");
    expect(
      onlineLocalComputer(
        computers.filter((known) => known.id !== "available"),
        "u1",
      ),
    ).toBeNull();
  });
});

describe("createQueueSettle", () => {
  it("keeps the phrase until the window passes and restarts for another target", () => {
    vi.useFakeTimers();
    const [target, setTarget] = createSignal<string | null>("r1:p5");
    let dispose = () => {};
    const settled = createRoot((cleanup) => {
      dispose = cleanup;
      return createQueueSettle(target);
    });
    flush();
    expect(settled()).toBe(false);
    vi.advanceTimersByTime(4999);
    flush();
    expect(settled()).toBe(false);
    vi.advanceTimersByTime(1);
    flush();
    expect(settled()).toBe(true);

    setTarget("r1:p6");
    flush();
    expect(settled()).toBe(false);
    vi.advanceTimersByTime(4999);
    flush();
    expect(settled()).toBe(false);
    vi.advanceTimersByTime(1);
    flush();
    expect(settled()).toBe(true);

    // Leaving the queue clears the wait and cancels the pending timer.
    setTarget(null);
    flush();
    expect(settled()).toBe(false);
    dispose();
  });

  it("cancels its timer when the owning component is disposed", () => {
    vi.useFakeTimers();
    let dispose = () => {};
    createRoot((cleanup) => {
      dispose = cleanup;
      createQueueSettle(() => "r1:p5");
    });
    flush();
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    dispose();
    expect(vi.getTimerCount()).toBe(0);
  });
});
