import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CLIENT_UPDATE_CHECK_SPACING_MS,
  CLIENT_UPDATE_IDLE_MS,
  CLIENT_UPDATE_REQUIRED_RETRIES,
  CLIENT_UPDATE_TICK_MS,
  createClientUpdateController,
  hasActiveTypedInput,
  hasOpenDialog,
  registerClientUpdateGuard,
} from "./clientUpdate";

afterEach(() => {
  vi.useRealTimers();
  document.body.innerHTML = "";
});

function createHarness(
  options: {
    holdsWorkInFlight?: boolean;
    hasUnsentDraft?: boolean;
    visibilityState?: DocumentVisibilityState;
    reloadCompatible?: (build: string | null, beforeNavigate: () => boolean) => Promise<boolean>;
    reloadRequired?: (build: string | null, beforeNavigate: () => boolean) => Promise<boolean>;
  } = {},
) {
  let now = 1_000_000;
  let visibilityState: DocumentVisibilityState = options.visibilityState ?? "visible";
  let workInFlight = options.holdsWorkInFlight ?? false;
  let unsentDraft = options.hasUnsentDraft ?? false;
  const listeners = new Map<string, Set<() => void>>();
  const docListeners = new Map<string, Set<() => void>>();
  let intervalCallback: (() => void) | null = null;
  const reloadCompatible = vi.fn(options.reloadCompatible ?? (async () => true));
  const reloadRequired = vi.fn(options.reloadRequired ?? (async () => true));
  const onRequiredDeferred = vi.fn();
  const onShowExpired = vi.fn();

  const doc = {
    get visibilityState() {
      return visibilityState;
    },
    get activeElement() {
      return document.activeElement;
    },
    querySelector: (selector: string) => document.querySelector(selector),
    addEventListener: (type: string, fn: () => void) => {
      const set = docListeners.get(type) ?? new Set();
      set.add(fn);
      docListeners.set(type, set);
    },
    removeEventListener: (type: string, fn: () => void) => {
      docListeners.get(type)?.delete(fn);
    },
  };

  const target = {
    addEventListener: (type: string, fn: () => void) => {
      const set = listeners.get(type) ?? new Set();
      set.add(fn);
      listeners.set(type, set);
    },
    removeEventListener: (type: string, fn: () => void) => {
      listeners.get(type)?.delete(fn);
    },
    setInterval: (cb: () => void) => {
      intervalCallback = cb;
      return 1;
    },
    clearInterval: () => {
      intervalCallback = null;
    },
  };

  const controller = createClientUpdateController({
    holdsWorkInFlight: () => workInFlight,
    hasUnsentDraft: () => unsentDraft,
    onRequiredDeferred,
    onShowExpired,
    reloadCompatible,
    reloadRequired,
    now: () => now,
    doc,
    target: target as unknown as Window,
  });

  const dispose = controller.install();

  return {
    controller,
    dispose,
    reloadCompatible,
    reloadRequired,
    onRequiredDeferred,
    onShowExpired,
    advance(ms: number) {
      now += ms;
    },
    tick() {
      now += CLIENT_UPDATE_TICK_MS;
      intervalCallback?.();
    },
    setVisibility(next: DocumentVisibilityState) {
      visibilityState = next;
      for (const fn of docListeners.get("visibilitychange") ?? []) fn();
    },
    fireInput(type = "keydown") {
      for (const fn of listeners.get(type) ?? []) fn();
    },
    setWorkInFlight(next: boolean) {
      workInFlight = next;
    },
    setUnsentDraft(next: boolean) {
      unsentDraft = next;
    },
  };
}

async function flush(): Promise<void> {
  for (let i = 0; i < 6; i += 1) await Promise.resolve();
}

describe("safe-moment client update coordinator", () => {
  it("detects typed text and open dialogs accurately", () => {
    const textarea = document.createElement("textarea");
    document.body.append(textarea);
    textarea.focus();
    expect(hasActiveTypedInput()).toBe(false);

    textarea.value = "draft reply";
    expect(hasActiveTypedInput()).toBe(true);

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    expect(hasOpenDialog()).toBe(true);
  });

  it("reloads a compatible update on tab hide, navigation, or idle when safe", async () => {
    const h = createHarness();
    h.controller.noteAvailable("0.1.0+next");
    await flush();
    expect(h.reloadCompatible).not.toHaveBeenCalled();

    // Switching conversations triggers a safe navigation reload.
    h.controller.noteNavigated();
    await flush();
    expect(h.reloadCompatible).toHaveBeenCalledWith("0.1.0+next", expect.any(Function));
    h.dispose();

    // Hidden tab reloads immediately once available.
    const hidden = createHarness({ visibilityState: "hidden" });
    hidden.controller.noteAvailable("0.1.0+next");
    await flush();
    expect(hidden.reloadCompatible).toHaveBeenCalledWith("0.1.0+next", expect.any(Function));
    hidden.dispose();

    // Idle reloads only after CLIENT_UPDATE_IDLE_MS without input.
    const idle = createHarness();
    idle.controller.noteAvailable("0.1.0+next");
    idle.tick();
    await flush();
    expect(idle.reloadCompatible).not.toHaveBeenCalled();
    idle.advance(CLIENT_UPDATE_IDLE_MS);
    idle.tick();
    await flush();
    expect(idle.reloadCompatible).toHaveBeenCalledWith("0.1.0+next", expect.any(Function));
    idle.dispose();
  });

  it("defers compatible updates while typing, holding a draft, sending, or showing a dialog", async () => {
    const h = createHarness({ hasUnsentDraft: true });
    h.controller.noteAvailable("0.1.0+next");
    h.setVisibility("hidden");
    h.controller.noteNavigated();
    h.advance(CLIENT_UPDATE_IDLE_MS);
    h.tick();
    await flush();
    expect(h.reloadCompatible).not.toHaveBeenCalled();

    // Clearing the draft lets the next navigation reload safely.
    h.setUnsentDraft(false);
    h.setWorkInFlight(true);
    h.controller.noteNavigated();
    await flush();
    expect(h.reloadCompatible).not.toHaveBeenCalled();

    h.setWorkInFlight(false);
    const dialog = document.createElement("div");
    dialog.setAttribute("aria-modal", "true");
    document.body.append(dialog);
    h.controller.noteNavigated();
    await flush();
    expect(h.reloadCompatible).not.toHaveBeenCalled();

    dialog.remove();
    h.advance(CLIENT_UPDATE_CHECK_SPACING_MS);
    h.controller.noteNavigated();
    await flush();
    expect(h.reloadCompatible).toHaveBeenCalledTimes(1);
    h.dispose();
  });

  it("reloads silently on protocol refusal without flashing expired when safe and ready", async () => {
    const h = createHarness({ reloadRequired: async () => true });
    const navigated = await h.controller.noteRequired("0.1.0+v50");
    expect(navigated).toBe(true);
    expect(h.reloadRequired).toHaveBeenCalledWith("0.1.0+v50", expect.any(Function));
    expect(h.onShowExpired).not.toHaveBeenCalled();
    h.dispose();
  });

  it("shows expired fallback during rolling deploy disagreement and retries until HTTP catches up", async () => {
    let served = false;
    const h = createHarness({
      reloadRequired: async () => served,
    });
    const first = await h.controller.noteRequired("0.1.0+v50");
    expect(first).toBe(false);
    expect(h.onShowExpired).toHaveBeenCalledWith("0.1.0+v50");

    // Still rolling out on the first minute tick.
    h.tick();
    await flush();
    expect(h.reloadRequired).toHaveBeenCalledTimes(2);

    // HTTP Pod catches up on the next tick and reloads automatically.
    served = true;
    h.tick();
    await flush();
    expect(h.reloadRequired).toHaveBeenCalledTimes(3);

    // After navigating, subsequent ticks do not keep probing.
    h.tick();
    await flush();
    expect(h.reloadRequired).toHaveBeenCalledTimes(3);
    h.dispose();
  });

  it("queues a required check that arrives mid-probe and cancels in-flight probes on reset", async () => {
    let finishCompat!: (value: boolean) => void;
    const captured: { beforeNavigate: (() => boolean) | null } = { beforeNavigate: null };
    const h = createHarness({
      reloadCompatible: async (_build, beforeNavigate) => {
        captured.beforeNavigate = beforeNavigate;
        return await new Promise<boolean>((resolve) => {
          finishCompat = resolve;
        });
      },
      reloadRequired: async () => false,
    });
    h.controller.noteAvailable("0.1.0+compat");
    h.controller.noteNavigated();
    await flush();
    expect(captured.beforeNavigate).not.toBeNull();
    expect(captured.beforeNavigate?.()).toBe(true);

    // Protocol refusal arrives while compatible probe is still in flight.
    await h.controller.noteRequired("0.1.0+v50");
    finishCompat(false);
    await flush();
    expect(h.reloadRequired).toHaveBeenCalledTimes(1);
    expect(h.onShowExpired).toHaveBeenCalledWith("0.1.0+v50");

    // Exhaust rolling retries cleanly.
    for (let i = 0; i < CLIENT_UPDATE_REQUIRED_RETRIES + 2; i += 1) {
      h.tick();
      await flush();
    }
    expect(h.reloadRequired).toHaveBeenCalledTimes(1 + CLIENT_UPDATE_REQUIRED_RETRIES);

    // Reset invalidates an in-flight beforeNavigate callback (e.g. on sign-out).
    h.controller.reset();
    expect(captured.beforeNavigate?.()).toBe(false);
    h.dispose();
  });

  it("defers noteRequired non-destructively while unsafe and reloads once safe", async () => {
    const h = createHarness({
      holdsWorkInFlight: true,
      reloadRequired: async () => true,
    });
    const first = await h.controller.noteRequired("0.1.0+v50");
    expect(first).toBe(false);
    expect(h.reloadRequired).not.toHaveBeenCalled();
    expect(h.onRequiredDeferred).toHaveBeenCalledWith("0.1.0+v50");
    expect(h.onShowExpired).not.toHaveBeenCalled();

    // Still unsafe across ticks: never shows expired or burns retries.
    for (let i = 0; i < CLIENT_UPDATE_REQUIRED_RETRIES + 2; i += 1) {
      h.tick();
      await flush();
    }
    expect(h.reloadRequired).not.toHaveBeenCalled();
    expect(h.onShowExpired).not.toHaveBeenCalled();

    // Once work finishes, the next navigation reloads silently without flashing expired.
    h.setWorkInFlight(false);
    h.controller.noteNavigated();
    await flush();
    expect(h.reloadRequired).toHaveBeenCalledTimes(1);
    expect(h.onShowExpired).not.toHaveBeenCalled();
    h.dispose();
  });

  it("defers noteRequired without showing expired when safety flips mid-probe", async () => {
    let finishProbe!: (value: boolean) => void;
    const captured: { beforeNavigate: (() => boolean) | null } = { beforeNavigate: null };
    const h = createHarness({
      reloadRequired: async (_build, beforeNavigate) => {
        captured.beforeNavigate = beforeNavigate;
        return await new Promise<boolean>((resolve) => {
          finishProbe = resolve;
        });
      },
    });
    const pending = h.controller.noteRequired("0.1.0+v50");
    await flush();
    expect(captured.beforeNavigate?.()).toBe(true);

    // User opens a dialog while the probe is in flight.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    expect(captured.beforeNavigate?.()).toBe(false);
    finishProbe(false);
    expect(await pending).toBe(false);
    expect(h.onRequiredDeferred).toHaveBeenCalledWith("0.1.0+v50");
    expect(h.onShowExpired).not.toHaveBeenCalled();

    // After closing the dialog, a rolling-deploy miss shows expired once.
    dialog.remove();
    h.reloadRequired.mockResolvedValue(false);
    h.controller.noteNavigated();
    await flush();
    expect(h.onShowExpired).toHaveBeenCalledTimes(1);
    expect(h.onShowExpired).toHaveBeenCalledWith("0.1.0+v50");
    h.dispose();
  });

  it("respects registered work and draft guards and cleans them up on unregister", async () => {
    let hasDraftAttachment = true;
    let hasInFlightUpload = false;
    const stopDraft = registerClientUpdateGuard("draft", () => hasDraftAttachment);
    const stopWork = registerClientUpdateGuard("work", () => hasInFlightUpload);
    const h = createHarness({
      reloadCompatible: async () => true,
      reloadRequired: async () => true,
    });
    try {
      h.controller.noteAvailable("0.1.0+next");
      h.controller.noteNavigated();
      await flush();
      expect(h.reloadCompatible).not.toHaveBeenCalled();

      // Draft guard does not block a required protocol reload.
      hasInFlightUpload = true;
      expect(await h.controller.noteRequired("0.1.0+v50")).toBe(false);
      expect(h.reloadRequired).not.toHaveBeenCalled();
      expect(h.onRequiredDeferred).toHaveBeenCalledWith("0.1.0+v50");

      hasInFlightUpload = false;
      h.controller.noteNavigated();
      await flush();
      expect(h.reloadRequired).toHaveBeenCalledTimes(1);

      hasDraftAttachment = false;
      h.advance(CLIENT_UPDATE_CHECK_SPACING_MS);
      h.controller.noteNavigated();
      await flush();
      expect(h.reloadCompatible).toHaveBeenCalledTimes(1);
    } finally {
      stopDraft();
      stopWork();
      h.dispose();
    }
  });
});
