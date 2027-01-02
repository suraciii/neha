import { createRoot, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, Session } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { emptySettingsState, type SettingsState } from "../store";
import { createSessionSection } from "./session";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const sessions: Session[] = [
  {
    id: "s1",
    kind: "browser",
    name: "Firefox",
    createdAt: 1_700_000_000_000_000,
    lastSeen: 1_700_000_100_000_000,
    current: true,
  },
  {
    id: "s2",
    kind: "cli",
    name: "laptop",
    createdAt: 1_700_000_000_000_000,
    lastSeen: 1_700_000_100_000_000,
    current: false,
  },
];

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function harness(options: { accountOpen?: boolean } = {}) {
  const [state, setState] = createStore(emptySettingsState());
  const patch = (values: Partial<SettingsState>) =>
    setState((draft) => {
      Object.assign(draft, values);
    });
  let open = options.accountOpen ?? true;
  const fail = vi.fn();
  const beginWrite = vi.fn(() => {
    patch({ managing: true, manageError: null });
    return (reason: unknown) => {
      fail(reason);
      patch({ managing: false, ...(open ? { manageError: reason } : {}) });
    };
  });
  let section!: ReturnType<typeof createSessionSection>;
  const dispose = createRoot((end) => {
    section = createSessionSection({
      commands: { command: vi.fn() } as unknown as Commands,
      patch,
      beginWrite,
      accountOpen: () => open,
      state,
      setState,
      account: () => account,
      refreshPeople: vi.fn(async () => {}),
    });
    return () => end();
  });
  disposers.push(dispose);
  return {
    section,
    state,
    patch,
    fail,
    beginWrite,
    setAccountOpen: (next: boolean) => {
      open = next;
    },
  };
}

describe("createSessionSection", () => {
  it("reports a Sessions read failure only on an open Account pane and clears only its own error", async () => {
    const { section, state, patch, setAccountOpen } = harness();
    const read = vi.spyOn(api, "sessions");
    const first = new ApiError(500, "internal", "sessions unavailable");
    read.mockRejectedValueOnce(first);

    await section.refreshSessions();

    expect(state.sessionsStatus).toBe("error");
    expect(state.manageError).toBe(first);
    expect(state.sessions).toEqual([]);

    // Another Settings command writes a newer refusal; a successful retry of
    // this read must not clear an error it does not own.
    const newer = new ApiError(409, "conflict", "newer refusal");
    patch({ manageError: newer });
    read.mockResolvedValueOnce(sessions);
    await section.refreshSessions();
    expect(state.sessionsStatus).toBe("ready");
    expect(state.sessions).toEqual(sessions);
    expect(state.manageError).toBe(newer);

    // A failure this read owns is cleared by its own successful retry.
    const owned = new ApiError(503, "unavailable", "still down");
    read.mockRejectedValueOnce(owned);
    await section.refreshSessions();
    expect(state.sessions).toEqual(sessions);
    expect(state.manageError).toBe(owned);
    read.mockResolvedValueOnce(sessions);
    await section.refreshSessions();
    expect(state.manageError).toBeNull();

    // A failure while the Account pane is closed keeps the status but leaves
    // the page error for another surface.
    setAccountOpen(false);
    const hidden = new ApiError(500, "internal", "closed pane");
    read.mockRejectedValueOnce(hidden);
    await section.refreshSessions();
    expect(state.sessionsStatus).toBe("error");
    expect(state.manageError).toBeNull();
  });

  it("revokes a session and refreshes the list, and reports a refusal through beginWrite", async () => {
    const read = vi.spyOn(api, "sessions").mockResolvedValue(sessions);
    const revoke = vi.spyOn(api, "revokeSession").mockResolvedValue(undefined);
    const { section, state, fail } = harness();

    expect(await section.revokeSession("s2")).toBe(true);
    expect(revoke).toHaveBeenCalledWith("s2");
    expect(read).toHaveBeenCalledOnce();
    expect(state.sessions).toEqual(sessions);
    expect(state.managing).toBe(false);
    expect(fail).not.toHaveBeenCalled();

    const refusal = new ApiError(500, "internal", "could not end the session");
    revoke.mockRejectedValueOnce(refusal);
    read.mockClear();
    expect(await section.revokeSession("s2")).toBe(false);
    expect(fail).toHaveBeenCalledWith(refusal);
    expect(read).not.toHaveBeenCalled();
    expect(state.sessions).toEqual(sessions);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal);
  });

  it("revokes the other sessions and refreshes the list", async () => {
    const read = vi.spyOn(api, "sessions").mockResolvedValue([sessions[0] as Session]);
    const revokeOthers = vi.spyOn(api, "revokeOtherSessions").mockResolvedValue(undefined);
    const { section, state, fail } = harness();

    expect(await section.revokeOtherSessions()).toBe(true);
    expect(revokeOthers).toHaveBeenCalledOnce();
    expect(read).toHaveBeenCalledOnce();
    expect(state.sessions).toEqual([sessions[0]]);
    expect(state.sessionsStatus).toBe("ready");
    expect(state.managing).toBe(false);
    expect(fail).not.toHaveBeenCalled();

    const refusal = new ApiError(500, "internal", "could not end the sessions");
    revokeOthers.mockRejectedValueOnce(refusal);
    read.mockClear();
    expect(await section.revokeOtherSessions()).toBe(false);
    expect(fail).toHaveBeenCalledWith(refusal);
    expect(read).not.toHaveBeenCalled();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal);
  });
});
