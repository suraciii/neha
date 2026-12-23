import { createRoot } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Computer } from "@/shared/api";
import { createComputerUpdateFollow } from "./updateFollow";

const computer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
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
};

function followWith(overrides: Partial<Parameters<typeof createComputerUpdateFollow>[0]> = {}) {
  let dispose = () => {};
  const follow = createRoot((cleanup) => {
    dispose = cleanup;
    return createComputerUpdateFollow({
      apply: async () => ({ ...computer, update_status: "updating" }),
      read: async () => ({ ...computer, update_status: "up_to_date" }),
      setPolicy: async () => ({ ...computer, update_policy: "auto" }),
      ...overrides,
    });
  });
  return { follow, dispose };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("computer update follow", () => {
  it("ignores a policy answer that arrives after the surface reset", async () => {
    let answer: (view: Computer) => void = () => {};
    const setPolicy = vi.fn(
      () =>
        new Promise<Computer>((resolve) => {
          answer = resolve;
        }),
    );
    const { follow } = followWith({ setPolicy });
    const pending = follow.choosePolicy("p1", "auto");
    follow.reset();
    answer({ ...computer, update_policy: "auto" });
    await pending;
    expect(follow.liveOf("p1")).toBeUndefined();
    expect(follow.policyDraft()).toBeNull();
    expect(follow.policySaving()).toBeNull();
    expect(follow.policyFailed()).toBeNull();
  });

  it("stops polling when its surface is disposed", async () => {
    vi.useFakeTimers();
    const read = vi.fn(async () => ({ ...computer, update_status: "updating" as const }));
    const { follow, dispose } = followWith({ read });
    follow.apply("p1");
    await Promise.resolve();
    await Promise.resolve();
    await vi.advanceTimersByTimeAsync(500);
    expect(read).not.toHaveBeenCalled();
    dispose();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(read).not.toHaveBeenCalled();
  });
});
