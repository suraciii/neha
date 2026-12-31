import { afterEach, describe, expect, it, vi } from "vitest";

import {
  api,
  apiRequest,
  apiRequestVoid,
  BOOT_REQUEST_TIMEOUT_MS,
  clearSpaceBootPrefetch,
  REQUEST_TIMEOUT_MS,
} from "./client";

afterEach(() => {
  clearSpaceBootPrefetch();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function hangingFetch() {
  let signal: AbortSignal | null | undefined;
  const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation((_path, init) => {
    signal = init?.signal;
    return new Promise<Response>((_resolve, reject) => {
      const abort = () => reject(signal?.reason ?? new DOMException("Aborted", "AbortError"));
      if (signal?.aborted) abort();
      else signal?.addEventListener("abort", abort, { once: true });
    });
  });
  return { fetchMock, signal: () => signal };
}

describe("the API transport's timeouts", () => {
  it("bounds an ordinary request at 15 seconds and does not retry the timeout", async () => {
    vi.useFakeTimers();
    const { fetchMock, signal } = hangingFetch();
    const pending = apiRequest("/api/space/invitations");
    const outcome = pending.then(
      () => null,
      (reason: unknown) => reason,
    );
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS - 1);
    expect(signal()?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    const reason = await outcome;
    expect(reason).toMatchObject({ name: "TimeoutError" });
    expect(signal()?.aborted).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("bounds apiRequestVoid at 15 seconds", async () => {
    vi.useFakeTimers();
    const { fetchMock, signal } = hangingFetch();
    const pending = apiRequestVoid("/api/space/members/u2/remove", { method: "POST" });
    const outcome = pending.then(
      () => null,
      (reason: unknown) => reason,
    );
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS - 1);
    expect(signal()?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(await outcome).toMatchObject({ name: "TimeoutError" });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("bounds every Boot read at 8 seconds", async () => {
    for (const [name, call] of [
      ["me", () => api.me()],
      ["spaceBootstrap", () => api.spaceBootstrap()],
      ["deploymentConfig", () => api.deploymentConfig()],
    ] as const) {
      vi.useFakeTimers();
      const { fetchMock, signal } = hangingFetch();
      const pending = call();
      const outcome = pending.then(
        () => null,
        (reason: unknown) => reason,
      );
      await vi.advanceTimersByTimeAsync(BOOT_REQUEST_TIMEOUT_MS - 1);
      expect(signal()?.aborted, name).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      expect(await outcome, name).toMatchObject({ name: "TimeoutError" });
      expect(fetchMock, name).toHaveBeenCalledTimes(1);
      vi.useRealTimers();
      vi.restoreAllMocks();
    }
  });

  it("combines the caller's signal with the timeout and preserves its reason", async () => {
    vi.useFakeTimers();
    const { fetchMock, signal } = hangingFetch();
    const controller = new AbortController();
    const pending = apiRequest("/api/space/invitations", { signal: controller.signal });
    const outcome = pending.then(
      () => null,
      (reason: unknown) => reason,
    );
    await vi.advanceTimersByTimeAsync(1_000);
    controller.abort("navigated away");
    expect(await outcome).toBe("navigated away");
    expect(signal()?.aborted).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("does not kill a large file upload with the ordinary request timeout", async () => {
    vi.useFakeTimers();
    const { fetchMock, signal } = hangingFetch();
    const controller = new AbortController();
    const originalXhr = globalThis.XMLHttpRequest;
    globalThis.XMLHttpRequest = undefined as unknown as typeof XMLHttpRequest;
    try {
      const pending = api.uploadFile(
        "c1",
        new Blob(["x"], { type: "text/plain" }),
        "a.txt",
        "text/plain",
        { signal: controller.signal },
      );
      const outcome = pending.then(
        () => null,
        (reason: unknown) => reason,
      );
      await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS * 2);
      expect(signal()?.aborted).toBe(false);
      controller.abort("stopped by the reader");
      expect(await outcome).toBe("stopped by the reader");
      expect(fetchMock).toHaveBeenCalledTimes(1);
    } finally {
      globalThis.XMLHttpRequest = originalXhr;
    }
  });
});
