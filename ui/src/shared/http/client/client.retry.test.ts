// The one repetition the HTTP transport makes on its own: a rolling
// deployment answers 421/502/503 or drops the connection while another node
// takes over. Only a request the Space can safely answer twice is repeated.
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError, api, apiRequest } from "./client";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

describe("the API transport's retry", () => {
  it("repeats a GET that met a handoff status and returns the final answer", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0.5);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(json({ name: "me" }));

    const answer = apiRequest<{ name: string }>("/api/me");
    await vi.advanceTimersByTimeAsync(350);

    await expect(answer).resolves.toEqual({ name: "me" });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("repeats a GET after a network failure", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockRejectedValueOnce(new TypeError("network"))
      .mockResolvedValueOnce(json([]));

    const answer = apiRequest<unknown[]>("/api/me");
    await vi.advanceTimersByTimeAsync(200);

    await expect(answer).resolves.toEqual([]);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("does not repeat a request whose method has side effects", async () => {
    const body = { code: "unavailable", message: "another node is taking over" };
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(json(body, 503));

    const refused = apiRequest("/api/host/logout", { method: "POST" });
    await expect(refused).rejects.toBeInstanceOf(ApiError);
    await expect(refused).rejects.toMatchObject({ status: 503, code: "unavailable" });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("repeats the file upload the Space dedupes by content", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0.5);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(null, { status: 421 }))
      .mockResolvedValueOnce(json({ name: "a.txt" }));
    // Exercise the fetch fallback used where XMLHttpRequest is unavailable.
    const originalXhr = globalThis.XMLHttpRequest;
    globalThis.XMLHttpRequest = undefined as unknown as typeof XMLHttpRequest;
    try {
      const upload = api.uploadFile(
        "c1",
        new Blob(["x"], { type: "text/plain" }),
        "a.txt",
        "text/plain",
      );
      await vi.advanceTimersByTimeAsync(350);

      await expect(upload).resolves.toEqual({ name: "a.txt" });
      expect(fetchMock).toHaveBeenCalledTimes(2);
    } finally {
      globalThis.XMLHttpRequest = originalXhr;
    }
  });

  it("does not retry an AbortError or TimeoutError", async () => {
    const abortError = new DOMException("aborted", "AbortError");
    const timeoutError = new DOMException("timed out", "TimeoutError");
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockRejectedValueOnce(abortError)
      .mockRejectedValueOnce(timeoutError);

    await expect(apiRequest("/api/me")).rejects.toBe(abortError);
    await expect(apiRequest("/api/me")).rejects.toBe(timeoutError);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("does not retry when the caller's signal aborts with a custom reason", async () => {
    const controller = new AbortController();
    const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementationOnce(() => {
      controller.abort("navigated away");
      return Promise.reject("navigated away");
    });

    await expect(apiRequest("/api/me", { signal: controller.signal })).rejects.toBe(
      "navigated away",
    );
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("stops waiting during retry backoff as soon as the signal aborts", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(1);
    const controller = new AbortController();
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response("handoff", { status: 503 }))
      .mockResolvedValueOnce(json({ name: "should not run" }));

    const pending = apiRequest("/api/me", { signal: controller.signal });
    // Let the first fetch resolve and enter the 500ms backoff pause.
    await Promise.resolve();
    await Promise.resolve();
    controller.abort("cancelled during pause");

    await expect(pending).rejects.toBe("cancelled during pause");
    await vi.advanceTimersByTimeAsync(1_000);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("cancels discarded handoff response bodies and preserves the final response body", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const cancelFirst = vi.fn(async () => undefined);
    const cancelSecond = vi.fn(async () => undefined);
    const first = new Response("handoff-1", { status: 502 });
    const second = new Response("handoff-2", { status: 503 });
    const final = json({ code: "unavailable", message: "still handing off" }, 503);
    Object.defineProperty(first, "body", { value: { cancel: cancelFirst } });
    Object.defineProperty(second, "body", { value: { cancel: cancelSecond } });
    if (!final.body) throw new Error("expected final response body");
    const cancelFinal = vi.spyOn(final.body, "cancel");

    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(first)
      .mockResolvedValueOnce(second)
      .mockResolvedValueOnce(final);

    const request = apiRequest("/api/me");
    const outcome = request.then(
      () => null,
      (reason: unknown) => reason,
    );
    await vi.advanceTimersByTimeAsync(200);
    await vi.advanceTimersByTimeAsync(200);

    expect(await outcome).toMatchObject({ status: 503, code: "unavailable" });
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(cancelFirst).toHaveBeenCalledTimes(1);
    expect(cancelSecond).toHaveBeenCalledTimes(1);
    expect(cancelFinal).not.toHaveBeenCalled();
  });

  it("skips sleeping when the signal is already aborted after a retryable status", async () => {
    const controller = new AbortController();
    const cancel = vi.fn(async () => undefined);
    const handoff = new Response("handoff", { status: 503 });
    Object.defineProperty(handoff, "body", { value: { cancel } });
    const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementationOnce(async () => {
      controller.abort("stopped");
      return handoff;
    });

    await expect(apiRequest("/api/me", { signal: controller.signal })).rejects.toBe("stopped");
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
