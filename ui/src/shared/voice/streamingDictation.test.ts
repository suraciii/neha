import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createStreamingDictation,
  type StreamingDictationOptions,
  type StreamingDictationSocket,
  voiceDictateUrl,
} from "./streamingDictation";

class FakeSocket implements StreamingDictationSocket {
  binaryType = "";
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  sent: Array<string | ArrayBuffer> = [];
  closeCalls = 0;

  url = "";

  send(data: string | ArrayBuffer): void {
    this.sent.push(data);
  }

  close(): void {
    this.closeCalls += 1;
    this.readyState = 3;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  frame(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }

  textFrames(): Array<Record<string, unknown>> {
    return this.sent
      .filter((entry): entry is string => typeof entry === "string")
      .map((entry) => JSON.parse(entry) as Record<string, unknown>);
  }

  binaryFrames(): ArrayBuffer[] {
    return this.sent.filter((entry): entry is ArrayBuffer => entry instanceof ArrayBuffer);
  }

  fail(): void {
    this.onerror?.();
  }

  closeFromServer(): void {
    this.readyState = 3;
    this.onclose?.();
  }
}

function pcmFrame(tag: number, rms: number): ArrayBuffer {
  const samples = new Int16Array(320);
  samples.fill(Math.round(Math.max(-1, Math.min(1, rms)) * 0x7fff));
  samples[0] = tag;
  return samples.buffer;
}

function setup(overrides: Partial<StreamingDictationOptions> = {}) {
  const partials: string[] = [];
  const socket = new FakeSocket();
  const session = createStreamingDictation({
    sttProvider: "p1",
    sttModel: "m1",
    chat: "c1",
    polish: true,
    onPartial: (text) => partials.push(text),
    createSocket: (url) => {
      socket.url = url;
      return socket;
    },
    ...overrides,
  });
  return { session, socket, partials };
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("streaming dictation channel", () => {
  it("builds the same-origin dictate WebSocket URL", () => {
    expect(voiceDictateUrl({ protocol: "https:", host: "space.example" })).toBe(
      "wss://space.example/api/voice/dictate",
    );
    expect(voiceDictateUrl({ protocol: "http:", host: "localhost:8080" })).toBe(
      "ws://localhost:8080/api/voice/dictate",
    );
  });

  it("sends Start with the chosen Speech Model, chat, and polish but no UI language", () => {
    const { session, socket } = setup({ location: { protocol: "https:", host: "space.example" } });
    session.start();
    expect(socket.url).toBe("wss://space.example/api/voice/dictate");
    socket.open();
    expect(socket.textFrames()).toEqual([
      {
        type: "start",
        stt_provider: "p1",
        stt_model: "m1",
        chat: "c1",
        polish: true,
      },
    ]);
    expect(socket.textFrames()[0]).not.toHaveProperty("language");
    session.cancel();
  });

  it("omits unset optional Start fields and keeps polish explicit", () => {
    const { session, socket } = setup({
      sttProvider: undefined,
      sttModel: undefined,
      chat: undefined,
      polish: false,
    });
    session.start();
    socket.open();
    expect(socket.textFrames()).toEqual([{ type: "start", polish: false }]);
    expect(socket.textFrames()[0]).not.toHaveProperty("language");
    session.cancel();
  });

  it("holds quiet PCM locally and sends buffered speech in order once speech is confirmed", () => {
    const { session, socket } = setup();
    session.start();
    socket.open();
    socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });

    const quiet1 = pcmFrame(1, 0);
    const quiet2 = pcmFrame(2, 0.001);
    const loud1 = pcmFrame(10, 0.2);
    const loud2 = pcmFrame(11, 0.2);
    const quiet3 = pcmFrame(3, 0);
    for (const frame of [quiet1, quiet2]) session.sendPcm(frame);
    expect(socket.binaryFrames()).toEqual([]);

    session.sendPcm(loud1);
    session.sendPcm(loud2);
    session.sendPcm(quiet3);
    expect(socket.binaryFrames()).toEqual([quiet1, quiet2, loud1, loud2, quiet3]);
    const tags = socket.binaryFrames().map((frame) => new Int16Array(frame)[0]);
    expect(tags).toEqual([1, 2, 10, 11, 3]);
    session.cancel();
  });

  it("buffers audio until Ready, including when the Space will finish over HTTP", () => {
    const { session, socket } = setup();
    session.start();
    socket.open();
    const quiet = pcmFrame(19, 0.001);
    const loud = Array.from({ length: 6 }, (_, index) => pcmFrame(20 + index, 0.2));
    session.sendPcm(quiet);
    for (const frame of loud) session.sendPcm(frame);
    expect(socket.binaryFrames()).toEqual([]);
    socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    expect(socket.binaryFrames()).toEqual([quiet, ...loud]);
    session.cancel();
  });

  it("tracks partials and resolves Final with raw text and polish state", async () => {
    const { session, socket, partials } = setup();
    session.start();
    socket.open();
    socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    session.sendPcm(pcmFrame(1, 0.2));
    socket.frame({ type: "partial", text: "hello" });
    socket.frame({ type: "partial", text: "hello world" });
    expect(partials).toEqual(["hello", "hello world"]);

    const finishing = session.finish();
    expect(socket.textFrames().at(-1)).toEqual({ type: "finish" });
    socket.frame({
      type: "final",
      text: "Hello, world.",
      raw_text: "hello world",
      polished: true,
    });
    await expect(finishing).resolves.toEqual({
      kind: "final",
      text: "Hello, world.",
      rawText: "hello world",
      polished: true,
    });
    expect(partials.at(-1)).toBe("");
    expect(socket.closeCalls).toBe(1);
  });

  it("reports unavailable without sending Finish when no loud PCM cleared the speech gate", async () => {
    const zero = setup();
    zero.session.start();
    zero.socket.open();
    zero.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    await expect(zero.session.finish()).resolves.toEqual({ kind: "unavailable" });
    expect(zero.socket.textFrames().some((frame) => frame.type === "finish")).toBe(false);
    expect(zero.socket.closeCalls).toBe(1);

    const quiet = setup();
    quiet.session.start();
    quiet.socket.open();
    quiet.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    quiet.session.sendPcm(pcmFrame(1, 0));
    quiet.session.sendPcm(pcmFrame(2, 0.001));
    await expect(quiet.session.finish()).resolves.toEqual({ kind: "unavailable" });
    expect(quiet.socket.binaryFrames()).toEqual([]);
    expect(quiet.socket.textFrames().some((frame) => frame.type === "finish")).toBe(false);
    expect(quiet.socket.closeCalls).toBe(1);
  });

  it("resolves Empty and Error terminal frames and clears the partial", async () => {
    const empty = setup();
    empty.session.start();
    empty.socket.open();
    empty.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    empty.session.sendPcm(pcmFrame(1, 0.2));
    empty.socket.frame({ type: "partial", text: "draft" });
    const emptyFinish = empty.session.finish();
    empty.socket.frame({ type: "empty" });
    await expect(emptyFinish).resolves.toEqual({ kind: "empty" });
    expect(empty.partials.at(-1)).toBe("");

    const failed = setup();
    failed.session.start();
    failed.socket.open();
    failed.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    failed.session.sendPcm(pcmFrame(1, 0.2));
    const errorFinish = failed.session.finish();
    failed.socket.frame({
      type: "error",
      code: "stt_failed",
      message: "The Provider failed.",
      recoverable: true,
    });
    await expect(errorFinish).resolves.toEqual({
      kind: "error",
      code: "stt_failed",
      message: "The Provider failed.",
      recoverable: true,
    });
  });

  it("reports an unavailable channel when the socket cannot open or drops before Final", async () => {
    const preReady = setup();
    preReady.session.start();
    preReady.socket.fail();
    await expect(preReady.session.finish()).resolves.toEqual({ kind: "unavailable" });
    expect(preReady.socket.closeCalls).toBeGreaterThanOrEqual(1);

    const dropped = setup();
    dropped.session.start();
    dropped.socket.open();
    dropped.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    dropped.session.sendPcm(pcmFrame(1, 0.2));
    const finishing = dropped.session.finish();
    dropped.socket.closeFromServer();
    await expect(finishing).resolves.toEqual({ kind: "unavailable" });

    const noReady = setup();
    noReady.session.start();
    noReady.socket.open();
    await expect(noReady.session.finish()).resolves.toEqual({ kind: "unavailable" });
    expect(noReady.socket.closeCalls).toBeGreaterThanOrEqual(1);
  });

  it("times out an unanswered Ready or Finish as unavailable", async () => {
    vi.useFakeTimers();
    const ready = setup({ readyTimeoutMs: 1000 });
    ready.session.start();
    ready.socket.open();
    await vi.advanceTimersByTimeAsync(1000);
    await expect(ready.session.finish()).resolves.toEqual({ kind: "unavailable" });
    expect(ready.socket.closeCalls).toBeGreaterThanOrEqual(1);

    const finish = setup({ finalTimeoutMs: 2000 });
    finish.session.start();
    finish.socket.open();
    finish.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    finish.session.sendPcm(pcmFrame(1, 0.2));
    const finishing = finish.session.finish();
    await vi.advanceTimersByTimeAsync(2000);
    await expect(finishing).resolves.toEqual({ kind: "unavailable" });
  });

  it("cancels the utterance, closes the socket, and ignores late frames", async () => {
    const { session, socket, partials } = setup();
    session.start();
    socket.open();
    socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    session.sendPcm(pcmFrame(1, 0.2));
    socket.frame({ type: "partial", text: "half a sentence" });
    const finishing = session.finish();
    session.cancel();
    await expect(finishing).resolves.toEqual({ kind: "cancelled" });
    expect(socket.textFrames().at(-1)).toEqual({ type: "cancel" });
    expect(socket.closeCalls).toBe(1);
    expect(partials.at(-1)).toBe("");
    // Handlers are detached on close, so a late Final cannot revive the take.
    socket.frame({ type: "final", text: "late", raw_text: "late", polished: false });
    await expect(session.finish()).resolves.toEqual({ kind: "cancelled" });
  });

  it("refuses to send audio after Finish or a terminal result", () => {
    const { session, socket } = setup();
    session.start();
    socket.open();
    socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    const initial = pcmFrame(29, 0.2);
    session.sendPcm(initial);
    const loud = Array.from({ length: 6 }, (_, index) => pcmFrame(30 + index, 0.2));
    session.finish();
    for (const frame of loud) session.sendPcm(frame);
    expect(socket.binaryFrames()).toEqual([initial]);
    session.cancel();
  });

  it("disposes without callbacks and resolves a pending Finish", async () => {
    const { session, socket, partials } = setup();
    session.start();
    socket.open();
    socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    session.sendPcm(pcmFrame(1, 0.2));
    socket.frame({ type: "partial", text: "one" });
    const finishing = session.finish();
    session.dispose();
    await expect(finishing).resolves.toEqual({ kind: "cancelled" });
    expect(partials).toEqual(["one"]);
    expect(socket.closeCalls).toBe(1);
  });
});
