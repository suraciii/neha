import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { browserLocation } from "@/shared/lib/navigation";
import { createSpaceActions } from "./spaceActions";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("createSpaceActions navigation hold recovery", () => {
  function setup() {
    const [busy, setBusy] = createSignal(false);
    const loadSpaces = vi.fn(async () => {});
    const setNotice = vi.fn();
    const setError = vi.fn();
    let actions!: ReturnType<typeof createSpaceActions>;
    const dispose = createRoot((stop) => {
      actions = createSpaceActions({
        busy,
        withBusy: async (action) => {
          setBusy(true);
          try {
            return await action();
          } finally {
            setBusy(false);
          }
        },
        ownsSpace: () => true,
        setSpaces: vi.fn(),
        setAdminSpaces: vi.fn(),
        setNotice,
        setError,
        loadSpaces,
        refs: {},
      });
      return stop;
    });
    return { actions, loadSpaces, dispose };
  }

  function mockCreateAndEnter() {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url === "/api/host/spaces") {
        return jsonResponse({ space: { id: "sp-new", name: "Lab" } });
      }
      if (url === "/api/host/spaces/sp-new/enter") {
        return jsonResponse({ url: "https://lab.example.test/__auth?code=123" });
      }
      return jsonResponse({});
    });
  }

  it("clears the create draft and refreshes spaces when the cross-origin handoff times out", async () => {
    mockCreateAndEnter();
    const { actions, loadSpaces, dispose } = setup();
    try {
      actions.setSpaceName("Lab");
      actions.setSpaceAddress("lab");
      actions.setSpaceCustomHost("lab.custom.test");

      const ok = await actions.create({ preventDefault: () => {} } as SubmitEvent);
      expect(ok).toBe(true);
      expect(actions.navigating()).toBe(true);
      expect(actions.spaceName()).toBe("Lab");
      expect(loadSpaces).not.toHaveBeenCalled();

      flush(() => vi.advanceTimersByTime(12_000));

      expect(actions.navigating()).toBe(false);
      expect(actions.openingSpaceId()).toBeNull();
      expect(actions.spaceName()).toBe("");
      expect(actions.spaceAddress()).toBe("");
      expect(actions.spaceCustomHost()).toBe("");
      expect(loadSpaces).toHaveBeenCalledTimes(1);
    } finally {
      dispose();
    }
  });

  it("clears the create draft on pagehide and refreshes spaces on bfcache pageshow", async () => {
    mockCreateAndEnter();
    const { actions, loadSpaces, dispose } = setup();
    try {
      actions.setSpaceName("Lab");
      actions.setSpaceAddress("lab");

      const ok = await actions.create({ preventDefault: () => {} } as SubmitEvent);
      expect(ok).toBe(true);
      expect(actions.navigating()).toBe(true);

      flush(() => window.dispatchEvent(new Event("pagehide")));
      expect(actions.navigating()).toBe(false);
      expect(actions.spaceName()).toBe("");
      expect(actions.spaceAddress()).toBe("");
      expect(loadSpaces).not.toHaveBeenCalled();

      const restored = new Event("pageshow") as PageTransitionEvent;
      Object.defineProperty(restored, "persisted", { value: true });
      window.dispatchEvent(restored);
      expect(loadSpaces).toHaveBeenCalledTimes(1);

      // A second persisted pageshow does not repeat the refresh.
      window.dispatchEvent(restored);
      expect(loadSpaces).toHaveBeenCalledTimes(1);
    } finally {
      dispose();
    }
  });
});
