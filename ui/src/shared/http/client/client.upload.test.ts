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
  const originalXhr = globalThis.XMLHttpRequest;
  let opened: { method: string; url: string } | null = null;
  const header: Record<string, string> = {};
  let sent: Blob | null = null;
  const listeners: Record<string, Array<(event?: unknown) => void>> = {};
  class UploadXhr {
    status = 200;
    responseText = JSON.stringify({ id: "f1", name: "a.txt" });
    withCredentials = false;
    upload = { addEventListener: () => {} };
    addEventListener(type: string, fn: (event?: unknown) => void) {
      const existing = listeners[type];
      if (existing) existing.push(fn);
      else listeners[type] = [fn];
    }
    open(method: string, url: string) {
      opened = { method, url };
    }
    setRequestHeader(name: string, value: string) {
      header[name.toLowerCase()] = value;
    }
    send(body: Blob) {
      sent = body;
      for (const fn of listeners.load ?? []) fn();
    }
    abort() {}
  }
  globalThis.XMLHttpRequest = UploadXhr as unknown as typeof XMLHttpRequest;
  try {
    const file = new File(["hello"], "a.txt", { type: "text/plain" });
    await expect(api.uploadFile("c1", file, "a.txt", "text/plain")).resolves.toMatchObject({
      id: "f1",
    });
    expect(opened).toEqual({
      method: "POST",
      url: "/api/chats/c1/files?name=a.txt&media_type=text%2Fplain",
    });
    expect(sent).toBe(file);
    expect(header["content-type"]).toBe("text/plain");
  } finally {
    globalThis.XMLHttpRequest = originalXhr;
  }
});

it("reports progress, retries 503, handles proxy 413, and aborts via XMLHttpRequest", async () => {
  const events: Array<{ loaded: number; total: number }> = [];
  const instances: FakeXhr[] = [];
  let mode: "retry-then-ok" | "proxy-413-null" | "hang-for-abort" = "retry-then-ok";
  let attempts = 0;

  class FakeXhr {
    status = 200;
    responseText = "";
    withCredentials = false;
    aborted = false;
    headers: Record<string, string> = {};
    private listeners: Record<string, Array<(event?: unknown) => void>> = {};
    upload = {
      addEventListener: (type: string, fn: (event?: unknown) => void) => {
        const key = `upload:${type}`;
        const list = this.listeners[key] ?? [];
        list.push(fn);
        this.listeners[key] = list;
      },
    };
    constructor() {
      instances.push(this);
    }
    addEventListener(type: string, fn: (event?: unknown) => void) {
      const list = this.listeners[type] ?? [];
      list.push(fn);
      this.listeners[type] = list;
    }
    open() {}
    setRequestHeader(name: string, value: string) {
      this.headers[name.toLowerCase()] = value;
    }
    abort() {
      this.aborted = true;
      for (const fn of this.listeners.abort ?? []) fn();
    }
    send(body: Blob) {
      attempts += 1;
      for (const fn of this.listeners["upload:progress"] ?? []) {
        fn({ lengthComputable: true, loaded: Math.floor(body.size / 2), total: body.size });
      }
      if (mode === "hang-for-abort") return;
      if (mode === "retry-then-ok" && attempts === 1) {
        this.status = 503;
        this.responseText = "unavailable";
        for (const fn of this.listeners.load ?? []) fn();
        return;
      }
      if (mode === "proxy-413-null") {
        this.status = 413;
        this.responseText = "null";
        for (const fn of this.listeners.load ?? []) fn();
        return;
      }
      this.status = 200;
      this.responseText = JSON.stringify({ id: "f2", name: "exam.mp3" });
      for (const fn of this.listeners.load ?? []) fn();
    }
  }
  const originalXhr = globalThis.XMLHttpRequest;
  globalThis.XMLHttpRequest = FakeXhr as unknown as typeof XMLHttpRequest;
  try {
    const file = new File(["0123456789"], "exam.mp3", { type: "audio/mpeg" });
    const summary = await api.uploadFile("c1", file, "exam.mp3", "audio/mpeg", {
      onProgress: (progress) => events.push(progress),
    });
    expect(summary).toMatchObject({ id: "f2", name: "exam.mp3" });
    expect(attempts).toBe(2);
    expect(instances[0]?.withCredentials).toBe(true);
    expect(instances[0]?.headers["content-type"]).toBe("audio/mpeg");
    expect(events).toEqual([
      { loaded: 5, total: 10 },
      { loaded: 5, total: 10 },
    ]);

    // A proxy 413 returning literal JSON `null` still produces an ApiError.
    mode = "proxy-413-null";
    await expect(
      api.uploadFile("c1", file, "exam.mp3", "audio/mpeg", { onProgress: () => {} }),
    ).rejects.toMatchObject({ status: 413, code: "http_error" });

    // An AbortSignal cancels the in-flight XHR cleanly with AbortError.
    mode = "hang-for-abort";
    const controller = new AbortController();
    const pending = api.uploadFile("c1", file, "exam.mp3", "audio/mpeg", {
      onProgress: () => {},
      signal: controller.signal,
    });
    const last = instances.at(-1);
    controller.abort();
    expect(last?.aborted).toBe(true);
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
  } finally {
    globalThis.XMLHttpRequest = originalXhr;
  }
});

it("fails a stalled upload after the idle timeout and resets it on progress", async () => {
  vi.useFakeTimers();
  const instances: FakeIdleXhr[] = [];
  class FakeIdleXhr {
    status = 200;
    responseText = JSON.stringify({ id: "f3", name: "big.bin" });
    withCredentials = false;
    aborted = false;
    private listeners: Record<string, Array<(event?: unknown) => void>> = {};
    upload = {
      addEventListener: (type: string, fn: (event?: unknown) => void) => {
        this.on("upload:" + type, fn);
      },
    };
    constructor() {
      instances.push(this);
    }
    private on(type: string, fn: (event?: unknown) => void) {
      const existing = this.listeners[type];
      if (existing) existing.push(fn);
      else this.listeners[type] = [fn];
    }
    addEventListener(type: string, fn: (event?: unknown) => void) {
      this.on(type, fn);
    }
    emit(type: string, event?: unknown) {
      for (const fn of this.listeners[type] ?? []) fn(event);
    }
    open() {}
    setRequestHeader() {}
    abort() {
      this.aborted = true;
      this.emit("abort");
    }
    send() {}
  }
  const originalXhr = globalThis.XMLHttpRequest;
  globalThis.XMLHttpRequest = FakeIdleXhr as unknown as typeof XMLHttpRequest;
  try {
    const file = new File(["0123456789"], "big.bin", { type: "application/octet-stream" });
    const stalled = api.uploadFile("c1", file, "big.bin", "application/octet-stream", {
      onProgress: () => {},
    });
    const stalledOutcome = stalled.then(
      () => null,
      (reason: unknown) => reason,
    );
    await vi.advanceTimersByTimeAsync(29_999);
    expect(instances[0]?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(instances[0]?.aborted).toBe(true);
    expect(await stalledOutcome).toMatchObject({ name: "TimeoutError" });
    expect(instances).toHaveLength(1);

    const slow = api.uploadFile("c1", file, "big.bin", "application/octet-stream", {
      onProgress: () => {},
    });
    const xhr = instances.at(-1);
    if (!xhr) throw new Error("no upload request");
    await vi.advanceTimersByTimeAsync(20_000);
    xhr.emit("upload:progress", { lengthComputable: true, loaded: 4, total: 10 });
    await vi.advanceTimersByTimeAsync(20_000);
    expect(xhr.aborted).toBe(false);
    xhr.emit("upload:progress", { lengthComputable: true, loaded: 8, total: 10 });
    await vi.advanceTimersByTimeAsync(20_000);
    xhr.emit("load");
    await expect(slow).resolves.toMatchObject({ id: "f3" });
  } finally {
    globalThis.XMLHttpRequest = originalXhr;
    vi.useRealTimers();
  }
});
