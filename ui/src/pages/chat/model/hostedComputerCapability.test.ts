import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, ComputerCapability } from "@/shared/api";
import { createHostedComputerCapability } from "./hostedComputerCapability";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function capability(overrides: Partial<ComputerCapability> = {}): ComputerCapability {
  return {
    hosted_computers: true,
    limit: 3,
    used: 1,
    space_limit: 10,
    space_used: 2,
    always_on: false,
    compute_supported: true,
    compute_rate_micro_usd_per_hour: 100,
    compute_paused: false,
    ...overrides,
  };
}

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
});

describe("createHostedComputerCapability", () => {
  it("refreshes on reconnect, peopleEvents, and sidebar reopen while avoiding flicker", async () => {
    const [hostedId, setHostedId] = createSignal<string | null>("c1");
    const [revision, setRevision] = createSignal(0);
    const [peopleEvents, setPeopleEvents] = createSignal(0);
    const [sidebarOpen, setSidebarOpen] = createSignal(true);

    const first = capability({ compute_paused: false });
    const afterReconnect = deferred<ComputerCapability>();
    const afterPeople = capability({ compute_paused: true, space_used: 4 });
    const afterReopen = capability({ compute_paused: false, space_used: 5 });
    const forSecondComputer = deferred<ComputerCapability>();

    const command = vi
      .fn()
      .mockResolvedValueOnce(first)
      .mockReturnValueOnce(afterReconnect.promise)
      .mockResolvedValueOnce(afterPeople)
      .mockResolvedValueOnce(afterReopen)
      .mockReturnValueOnce(forSecondComputer.promise);

    const commands = {
      command,
      connectionRevision: () => revision(),
    } as unknown as Commands;

    let read!: () => ComputerCapability | null;
    createRoot((dispose) => {
      disposers.push(dispose);
      read = createHostedComputerCapability({
        commands,
        hostedComputerId: hostedId,
        peopleEvents,
        sidebarOpen,
      });
    });

    flush();
    await vi.waitFor(() => expect(read()).toEqual(first));
    expect(command).toHaveBeenCalledTimes(1);

    // Reconnect refreshes without clearing the last known capability mid-flight.
    flush(() => setRevision(1));
    expect(command).toHaveBeenCalledTimes(2);
    expect(read()).toEqual(first);
    const reconnected = capability({ compute_paused: true });
    afterReconnect.resolve(reconnected);
    await vi.waitFor(() => expect(read()).toEqual(reconnected));

    // People/policy events trigger a refresh.
    flush(() => setPeopleEvents(1));
    await vi.waitFor(() => expect(read()).toEqual(afterPeople));
    expect(command).toHaveBeenCalledTimes(3);

    // Closing the sidebar does not trigger a refresh, while reopening does.
    flush(() => setSidebarOpen(false));
    expect(command).toHaveBeenCalledTimes(3);
    flush(() => setSidebarOpen(true));
    await vi.waitFor(() => expect(read()).toEqual(afterReopen));
    expect(command).toHaveBeenCalledTimes(4);

    // Switching to another Hosted Computer clears immediately to avoid showing
    // the previous computer's capability while loading.
    flush(() => setHostedId("c2"));
    expect(read()).toBeNull();
    expect(command).toHaveBeenCalledTimes(5);
    const secondCap = capability({ used: 2 });
    forSecondComputer.resolve(secondCap);
    await vi.waitFor(() => expect(read()).toEqual(secondCap));

    // Clearing the Hosted Computer resets to null without issuing a command.
    flush(() => setHostedId(null));
    expect(read()).toBeNull();
    expect(command).toHaveBeenCalledTimes(5);
  });
});
