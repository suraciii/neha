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

it("uploads through S3 staging when directed", async () => {
  const fetchMock = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(
      json({
        staging: "stage-1",
        upload_url: "https://bucket.example/presigned",
        headers: { "x-amz-server-side-encryption": "AES256" },
        method: "PUT",
        expires_in: 600,
      }),
    )
    .mockResolvedValueOnce(new Response(null, { status: 200 }))
    .mockResolvedValueOnce(json({ id: "f1", name: "a.txt" }));
  const file = new File(["hello"], "a.txt", { type: "text/plain" });

  await expect(api.uploadFile("c1", file, "a.txt", "text/plain", true)).resolves.toMatchObject({
    id: "f1",
  });

  expect(fetchMock).toHaveBeenCalledTimes(3);
  const startCall = fetchMock.mock.calls[0]!;
  expect(startCall[0]).toBe("/api/files/staging");
  const start = startCall[1] as RequestInit;
  expect(start.method).toBe("POST");
  expect(JSON.parse(String(start.body))).toEqual({
    chat: "c1",
    name: "a.txt",
    media_type: "text/plain",
  });
  const putCall = fetchMock.mock.calls[1]!;
  expect(putCall[0]).toBe("https://bucket.example/presigned");
  const put = putCall[1] as RequestInit;
  expect(put.method).toBe("PUT");
  expect(put.headers).toEqual({ "x-amz-server-side-encryption": "AES256" });
  expect(put.body).toBe(file);
  const promoteCall = fetchMock.mock.calls[2]!;
  expect(promoteCall[0]).toBe("/api/files/staging/stage-1/promote");
  const promote = promoteCall[1] as RequestInit;
  expect(JSON.parse(String(promote.body))).toEqual({
    chat: "c1",
    name: "a.txt",
    media_type: "text/plain",
  });
});

it("falls back to the streamed route when staging is unavailable", async () => {
  const fetchMock = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(
      json({ code: "invalid_argument", message: "direct S3 upload is not configured" }, 400),
    )
    .mockResolvedValueOnce(json({ id: "f2", name: "b.txt" }));

  await expect(
    api.uploadFile("c1", new Blob(["x"]), "b.txt", "text/plain", true),
  ).resolves.toMatchObject({ id: "f2" });

  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(fetchMock.mock.calls[1]![0]).toContain("/api/chats/c1/files?");
});
