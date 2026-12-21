import { afterEach, expect, it, vi } from "vitest";
import { api } from "./client";

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

afterEach(() => vi.restoreAllMocks());

it("reads the voice config and posts the recording bytes with query options", async () => {
  const config = {
    available: true,
    auto: {
      provider_id: "p1",
      provider_name: "OpenAI",
      provider_scope: "space",
      model_id: "m1",
      model: "gpt-4o-transcribe",
      display_name: "GPT-4o Transcribe",
    },
    models: [],
  };
  const result = { raw_text: "hello world", text: "Hello, world." };
  const fetchMock = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(json(config))
    .mockResolvedValueOnce(json(result));

  await expect(api.voiceConfig()).resolves.toEqual(config);
  const blob = new Blob(["bytes"], { type: "audio/webm" });
  const controller = new AbortController();
  await expect(
    api.transcribeAudio(blob, {
      polish: true,
      durationMs: 1234.4,
      provider: "p1",
      model: "m1",
      chat: "c1",
      signal: controller.signal,
    }),
  ).resolves.toEqual(result);

  expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/voice/config");
  const [url, init] = fetchMock.mock.calls[1] ?? [];
  expect(url).toBe(
    "/api/voice/transcribe?polish=true&duration_ms=1234&provider=p1&model=m1&chat=c1",
  );
  expect(init?.method).toBe("POST");
  expect(init?.body).toBe(blob);
  expect(init?.credentials).toBe("include");
  expect(init?.signal).toBe(controller.signal);
  expect(new Headers(init?.headers).get("content-type")).toBe("audio/webm");
});

it("defaults the recording content type when the blob carries none", async () => {
  const fetchMock = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(json({ raw_text: "hi", text: "hi" }));
  const blob = new Blob(["bytes"]);
  await api.transcribeAudio(blob, { polish: false, durationMs: 0 });
  const [url, init] = fetchMock.mock.calls[0] ?? [];
  expect(url).toBe("/api/voice/transcribe?polish=false&duration_ms=0");
  expect(new Headers(init?.headers).get("content-type")).toBe("audio/webm");
});
