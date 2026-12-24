import { describe, expect, it, vi } from "vitest";

import { registerServiceWorker, shouldRegisterServiceWorker } from "./pwa";

// A page that records the load listener and the worker registration it gets.
function fakeWindow(readyState: DocumentReadyState) {
  let loaded: (() => void) | undefined;
  const register = vi.fn(async () => undefined);
  const target = {
    location: { protocol: "https:", hostname: "neha.example.com" },
    document: { readyState },
    addEventListener: (name: string, listener: () => void) => {
      if (name === "load") loaded = listener;
    },
    navigator: { serviceWorker: { register } },
  } as unknown as Window;
  return {
    target,
    navigator: target.navigator,
    register,
    load: () => loaded?.(),
  };
}

describe("the installed shell", () => {
  it("registers on HTTPS and on a local test host", () => {
    expect(shouldRegisterServiceWorker({ protocol: "https:", hostname: "neha.example.com" })).toBe(
      true,
    );
    expect(shouldRegisterServiceWorker({ protocol: "http:", hostname: "localhost" })).toBe(true);
    expect(shouldRegisterServiceWorker({ protocol: "http:", hostname: "127.0.0.1" })).toBe(true);
  });

  it("leaves the local Space and the desktop shell alone", () => {
    expect(
      shouldRegisterServiceWorker({ protocol: "http:", hostname: "neha-abc123.localhost" }),
    ).toBe(false);
    expect(shouldRegisterServiceWorker({ protocol: "http:", hostname: "192.0.2.1" })).toBe(false);
    expect(
      shouldRegisterServiceWorker({ protocol: "https:", hostname: "neha.example.com" }, true),
    ).toBe(false);
  });

  it("skips registration and unregisters stale workers inside the desktop shell", async () => {
    const unregister = vi.fn(async () => true);
    const register = vi.fn(async () => undefined);
    const target = {
      location: { protocol: "https:", hostname: "neha.example.com" },
      document: { readyState: "complete" },
      addEventListener: vi.fn(),
      nehaDesktop: {},
      navigator: {
        serviceWorker: {
          register,
          getRegistrations: vi.fn(async () => [{ unregister }]),
        },
      },
    } as unknown as Window;

    registerServiceWorker(target, target.navigator);
    await Promise.resolve();
    await Promise.resolve();

    expect(register).not.toHaveBeenCalled();
    expect(unregister).toHaveBeenCalledOnce();
  });

  it("registers when the document already finished loading", () => {
    const page = fakeWindow("complete");

    registerServiceWorker(page.target, page.navigator);

    expect(page.register).toHaveBeenCalledWith("/sw.js");
  });

  it("waits for the load event while the document is still loading", () => {
    const page = fakeWindow("loading");

    registerServiceWorker(page.target, page.navigator);
    expect(page.register).not.toHaveBeenCalled();

    page.load();
    expect(page.register).toHaveBeenCalledWith("/sw.js");
  });
});
