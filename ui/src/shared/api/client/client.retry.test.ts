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

    const upload = api.uploadFile(
      "c1",
      new Blob(["x"], { type: "text/plain" }),
      "a.txt",
      "text/plain",
    );
    await vi.advanceTimersByTimeAsync(350);

    await expect(upload).resolves.toEqual({ name: "a.txt" });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });
});
