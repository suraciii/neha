import { describe, expect, it, vi } from "vitest";
import type { SettingsState } from "@/pages/settings";
import type { Commands } from "@/shared/api";
import { createPreferences } from "./preferences";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function setup() {
  const state = {
    inFlightMode: "steer",
    approvalMode: "standard",
    autoReviewAvailable: null,
  } as SettingsState;
  const command = vi.fn();
  const commands = { command } as unknown as Commands;
  const preferences = createPreferences({
    commands,
    settings: () => state,
    setSettings: (update) => update(state),
  });
  return { state, command, preferences };
}

describe("preferences", () => {
  it("applies a read when nothing changed while it ran", async () => {
    const { state, command, preferences } = setup();
    const pending = deferred<{ in_flight_mode: "queue" }>();
    command.mockReturnValueOnce(pending.promise);

    const read = preferences.readInFlightMode();
    pending.resolve({ in_flight_mode: "queue" });
    await read;

    expect(command).toHaveBeenCalledWith("preference_list");
    expect(state.inFlightMode).toBe("queue");
  });

  it("keeps a local change that lands before the read answers", async () => {
    const { state, command, preferences } = setup();
    const pending = deferred<{ in_flight_mode: "steer" }>();
    command.mockReturnValueOnce(pending.promise);

    const read = preferences.readInFlightMode();
    preferences.updateSettings({ inFlightMode: "queue" });
    pending.resolve({ in_flight_mode: "steer" });
    await read;

    expect(state.inFlightMode).toBe("queue");
  });

  it("keeps a local change that lands before a write answers", async () => {
    const { state, command, preferences } = setup();
    const pending = deferred<{ in_flight_mode: "queue" }>();
    command.mockReturnValueOnce(pending.promise);

    const write = preferences.writeInFlightMode("queue");
    preferences.updateSettings({ inFlightMode: "steer" });
    pending.resolve({ in_flight_mode: "queue" });
    await write;

    expect(state.inFlightMode).toBe("steer");
  });

  it("applies the approval read and its availability", async () => {
    const { state, command, preferences } = setup();
    const pending = deferred<{
      approval_mode: "auto";
      auto_review_available: boolean;
    }>();
    command.mockReturnValueOnce(pending.promise);

    const read = preferences.readApprovalMode();
    pending.resolve({ approval_mode: "auto", auto_review_available: true });
    await read;

    expect(state.approvalMode).toBe("auto");
    expect(state.autoReviewAvailable).toBe(true);
  });
});
