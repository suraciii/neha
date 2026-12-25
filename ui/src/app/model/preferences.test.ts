import { describe, expect, it, vi } from "vitest";
import type { SettingsState } from "@/pages/settings";
import type { Commands } from "@/shared/api";
import { createPreferences } from "./preferences";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function setup() {
  const state = {
    inFlightMode: "steer",
    approvalMode: "standard",
    autoReviewAvailable: null,
    reviewModelConfigured: null,
    reviewModelEffective: null,
    approvalExceptions: [],
  } as unknown as SettingsState;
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
      review_model_configured: string | null;
      review_model_effective: {
        id: string;
        name: string;
        source: "space" | "config" | "default" | "personal";
      } | null;
    }>();
    command.mockReturnValueOnce(pending.promise);

    const read = preferences.readApprovalMode();
    pending.resolve({
      approval_mode: "auto",
      auto_review_available: true,
      review_model_configured: "m2",
      review_model_effective: { id: "m2", name: "Haiku", source: "space" },
    });
    await read;

    expect(state.approvalMode).toBe("auto");
    expect(state.autoReviewAvailable).toBe(true);
    expect(state.reviewModelConfigured).toBe("m2");
    expect(state.reviewModelEffective).toEqual({ id: "m2", name: "Haiku", source: "space" });
  });

  it("leaves the review Model empty for an older Space that omits its fields", async () => {
    const { state, command, preferences } = setup();
    // A Space from before review Models were reported answers only the older
    // fields; the reader must not invent a choice or an effective Model.
    const olderSpace = { approval_mode: "auto", auto_review_available: true } as const;
    command.mockReturnValueOnce(Promise.resolve(olderSpace));

    await preferences.readApprovalMode();

    expect(state.approvalMode).toBe("auto");
    expect(state.autoReviewAvailable).toBe(true);
    expect(state.reviewModelConfigured).toBeNull();
    expect(state.reviewModelEffective).toBeNull();
  });

  it("settles a review Model save with the effective answer of the next read", async () => {
    const { state, command, preferences } = setup();
    command.mockReturnValueOnce(Promise.resolve({ model: "m2" })).mockReturnValueOnce(
      Promise.resolve({
        in_flight_mode: "steer",
        approval_mode: "auto",
        auto_review_available: true,
        review_model_configured: "m2",
        review_model_effective: { id: "m2", name: "Haiku", source: "space" },
      }),
    );

    await preferences.writeReviewModel("m2");

    expect(command).toHaveBeenNthCalledWith(1, "space_review_model_set", { model: "m2" });
    expect(command).toHaveBeenNthCalledWith(2, "preference_list");
    expect(state.approvalMode).toBe("auto");
    expect(state.autoReviewAvailable).toBe(true);
    expect(state.reviewModelConfigured).toBe("m2");
    expect(state.reviewModelEffective).toEqual({ id: "m2", name: "Haiku", source: "space" });
  });

  it("lets a review Model save settle without a competing event read", async () => {
    const { state, command, preferences } = setup();
    const saving = deferred<{ model: string }>();
    const ownRead = deferred<{
      approval_mode: "auto";
      auto_review_available: boolean;
      review_model_configured: string | null;
      review_model_effective: { id: string; name: string; source: "space" } | null;
    }>();
    command.mockReturnValueOnce(saving.promise).mockReturnValueOnce(ownRead.promise);

    const write = preferences.writeReviewModel("m2");
    // The record event for the save arrives before the command answers.
    await preferences.refreshApprovalPreferences();
    expect(command.mock.calls.map(([name]) => name)).toEqual(["space_review_model_set"]);

    saving.resolve({ model: "m2" });
    await Promise.resolve();
    // Another event during the save's own read still leaves that answer alone.
    await preferences.refreshApprovalPreferences();
    expect(command.mock.calls.map(([name]) => name)).toEqual([
      "space_review_model_set",
      "preference_list",
    ]);

    ownRead.resolve({
      approval_mode: "auto",
      auto_review_available: true,
      review_model_configured: "m2",
      review_model_effective: { id: "m2", name: "Mini", source: "space" },
    });
    await write;
    expect(state.reviewModelConfigured).toBe("m2");
    expect(state.reviewModelEffective).toEqual({ id: "m2", name: "Mini", source: "space" });
  });

  it("reads another client's approval change after the save settles", async () => {
    const { state, command, preferences } = setup();
    command.mockResolvedValueOnce({
      approval_mode: "standard",
      auto_review_available: true,
      review_model_configured: null,
      review_model_effective: { id: "m1", name: "Atlas", source: "default" },
    });

    await preferences.refreshApprovalPreferences();

    expect(command).toHaveBeenCalledWith("preference_list");
    expect(state.approvalMode).toBe("standard");
    expect(state.reviewModelEffective).toEqual({ id: "m1", name: "Atlas", source: "default" });
  });

  it("keeps the review Model fields when only the approval mode changes", async () => {
    const { state, command, preferences } = setup();
    state.autoReviewAvailable = true;
    state.reviewModelConfigured = "m2";
    state.reviewModelEffective = { id: "m2", name: "Haiku", source: "space" };
    command.mockReturnValueOnce(Promise.resolve({ approval_mode: "never_ask" }));

    await preferences.writeApprovalMode("never_ask");

    expect(state.approvalMode).toBe("never_ask");
    expect(state.autoReviewAvailable).toBe(true);
    expect(state.reviewModelConfigured).toBe("m2");
    expect(state.reviewModelEffective).toEqual({ id: "m2", name: "Haiku", source: "space" });
  });

  it("applies the approval exceptions carried by the approval preference read", async () => {
    const { state, command, preferences } = setup();
    const exceptions = [
      { id: "builtin:payments", effect: "ask", text: "", enabled: true, created_at: 0 },
      { id: "e1", effect: "allow", text: "Send routine updates", enabled: true, created_at: 1 },
    ];
    command.mockResolvedValueOnce({
      approval_mode: "auto",
      auto_review_available: true,
      review_model_configured: null,
      review_model_effective: null,
      approval_exceptions: exceptions,
    });

    await preferences.readApprovalMode();

    expect(state.approvalExceptions).toEqual(exceptions);
  });

  it("treats an older Space's omitted approval exceptions as none", async () => {
    const { state, command, preferences } = setup();
    command.mockResolvedValueOnce({
      approval_mode: "standard",
      auto_review_available: false,
      review_model_configured: null,
      review_model_effective: null,
    });

    await preferences.readApprovalMode();

    expect(state.approvalExceptions).toEqual([]);
  });

  it("keeps the approval exceptions when only the approval mode changes", async () => {
    const { state, command, preferences } = setup();
    state.approvalExceptions = [
      { id: "builtin:payments", effect: "ask", text: "", enabled: false, created_at: 0 },
    ];
    command.mockResolvedValueOnce(Promise.resolve({ approval_mode: "never_ask" }));

    await preferences.writeApprovalMode("never_ask");

    expect(state.approvalMode).toBe("never_ask");
    expect(state.approvalExceptions).toEqual([
      { id: "builtin:payments", effect: "ask", text: "", enabled: false, created_at: 0 },
    ]);
  });

  it("drops an in-flight preference_list resolved after reset()", async () => {
    const { state, command, preferences } = setup();
    const stale = deferred<{
      in_flight_mode: "queue";
      approval_mode: "auto";
      auto_review_available: boolean;
    }>();
    command.mockReturnValueOnce(stale.promise);

    const read = preferences.readPreferences();
    // Simulate session leave resetting preferences and store state.
    preferences.reset();
    state.inFlightMode = "steer";
    state.approvalMode = "standard";

    stale.resolve({
      in_flight_mode: "queue",
      approval_mode: "auto",
      auto_review_available: true,
    });
    await read;

    expect(state.inFlightMode).toBe("steer");
    expect(state.approvalMode).toBe("standard");
    expect(state.autoReviewAvailable).toBeNull();

    // A subsequent read after reset issues a fresh command rather than reusing the old promise.
    command.mockResolvedValueOnce({
      in_flight_mode: "queue",
      approval_mode: "standard",
      auto_review_available: false,
    });
    await preferences.readPreferences();
    expect(command).toHaveBeenCalledTimes(2);
    expect(state.inFlightMode).toBe("queue");
  });

  it("does not write reviewModelConfigured in catch after reset()", async () => {
    const { state, command, preferences } = setup();
    const save = deferred<{ model: string }>();
    const refresh = deferred<never>();
    command.mockReturnValueOnce(save.promise).mockReturnValueOnce(refresh.promise);

    const write = preferences.writeReviewModel("m-stale");
    save.resolve({ model: "m-stale" });
    await Promise.resolve();

    preferences.reset();
    state.reviewModelConfigured = null;
    refresh.reject(new Error("disconnected"));
    await write;

    expect(state.reviewModelConfigured).toBeNull();
  });
});
