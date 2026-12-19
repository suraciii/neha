import { afterEach, expect, it, vi } from "vitest";

import { api } from "./client";

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

afterEach(() => {
  vi.restoreAllMocks();
});

it("uploads every File through the Space's streamed route", async () => {
  const fetchMock = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(json({ id: "f1", name: "a.txt" }));
  const file = new File(["hello"], "a.txt", { type: "text/plain" });

  await expect(api.uploadFile("c1", file, "a.txt", "text/plain")).resolves.toMatchObject({
    id: "f1",
  });

  expect(fetchMock).toHaveBeenCalledTimes(1);
  const [url, init] = fetchMock.mock.calls[0] ?? [];
  expect(url).toBe("/api/chats/c1/files?name=a.txt&media_type=text%2Fplain");
  expect(init?.method).toBe("POST");
  expect(init?.body).toBe(file);
  expect(init?.credentials).toBe("include");
  expect(new Headers(init?.headers).get("content-type")).toBe("text/plain");
});
