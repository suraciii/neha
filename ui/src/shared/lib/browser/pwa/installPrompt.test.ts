import { afterEach, describe, expect, it, vi } from "vitest";

import {
  canInstallFromPrompt,
  installPromptCapture,
  promptInstall,
  resetInstallPrompt,
  wasAppInstalled,
  watchAppInstalled,
  watchInstallPrompt,
} from "./installPrompt";

function fakeWindow(): {
  target: Window;
  fire: (type: string, event: unknown) => void;
} {
  const handlers = new Map<string, ((event: unknown) => void)[]>();
  const target = {
    addEventListener(type: string, handler: (event: unknown) => void) {
      handlers.set(type, [...(handlers.get(type) ?? []), handler]);
    },
  } as unknown as Window;
  return {
    target,
    fire(type, event) {
      for (const handler of handlers.get(type) ?? []) handler(event);
    },
  };
}

function offer() {
  return {
    preventDefault: vi.fn(),
    prompt: vi.fn(async () => undefined),
    userChoice: Promise.resolve({ outcome: "accepted" as const }),
  };
}

afterEach(() => {
  resetInstallPrompt();
});

describe("the browser's install offer", () => {
  it("holds the event and prevents the browser's own banner", () => {
    const { target, fire } = fakeWindow();
    installPromptCapture(target);
    expect(canInstallFromPrompt()).toBe(false);

    const event = offer();
    fire("beforeinstallprompt", event);

    expect(event.preventDefault).toHaveBeenCalledTimes(1);
    expect(canInstallFromPrompt()).toBe(true);
  });

  it("spends the held prompt on the first click and reports that it was shown", async () => {
    const { target, fire } = fakeWindow();
    installPromptCapture(target);
    const event = offer();
    fire("beforeinstallprompt", event);

    await expect(promptInstall()).resolves.toBe(true);
    expect(event.prompt).toHaveBeenCalledTimes(1);
    // The browser will not offer it again: a second click has nothing to show.
    expect(canInstallFromPrompt()).toBe(false);
    await expect(promptInstall()).resolves.toBe(false);
  });

  it("reports no prompt when the browser never offered one", async () => {
    const { target } = fakeWindow();
    installPromptCapture(target);
    await expect(promptInstall()).resolves.toBe(false);
    expect(canInstallFromPrompt()).toBe(false);
  });

  it("tells a subscriber when the offer arrives and when it is spent", () => {
    const { target, fire } = fakeWindow();
    installPromptCapture(target);
    const seen: boolean[] = [];
    const stop = watchInstallPrompt(() => seen.push(canInstallFromPrompt()));

    fire("beforeinstallprompt", offer());
    expect(seen).toEqual([true]);

    fire("appinstalled", {});
    expect(seen).toEqual([true, false]);
    expect(canInstallFromPrompt()).toBe(false);

    stop();
    fire("beforeinstallprompt", offer());
    expect(seen).toEqual([true, false]);
  });

  it("tracks appinstalled separately and notifies subscribers until reset", () => {
    const { target, fire } = fakeWindow();
    installPromptCapture(target);
    const seen: boolean[] = [];
    const stop = watchAppInstalled(() => seen.push(wasAppInstalled()));

    expect(wasAppInstalled()).toBe(false);
    fire("appinstalled", {});
    expect(wasAppInstalled()).toBe(true);
    expect(seen).toEqual([true]);

    resetInstallPrompt();
    expect(wasAppInstalled()).toBe(false);
    expect(seen).toEqual([true, false]);

    stop();
    fire("appinstalled", {});
    expect(seen).toEqual([true, false]);
  });

  it("treats a refused prompt as shown but unavailable", async () => {
    const { target, fire } = fakeWindow();
    installPromptCapture(target);
    const event = offer();
    event.prompt = vi.fn(async () => {
      throw new Error("dismissed");
    });
    fire("beforeinstallprompt", event);

    await expect(promptInstall()).resolves.toBe(false);
    expect(canInstallFromPrompt()).toBe(false);
  });
});
