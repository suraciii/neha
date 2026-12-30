import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createDictationRecorder,
  DictationRecorderError,
  isSilentTake,
  pickRecorderMimeType,
  SILENCE_MIN_ACTIVE_MS,
  SILENCE_PEAK_THRESHOLD,
} from "./recorder";

class FakeTrack {
  stop = vi.fn();
  kind = "audio";
  private listeners = new Map<string, Set<() => void>>();

  addEventListener(type: string, listener: () => void) {
    const set = this.listeners.get(type) ?? new Set();
    set.add(listener);
    this.listeners.set(type, set);
  }

  removeEventListener(type: string, listener: () => void) {
    this.listeners.get(type)?.delete(listener);
  }

  emitEnded() {
    for (const listener of [...(this.listeners.get("ended") ?? [])]) listener();
  }
}

class FakeStream {
  tracks = [new FakeTrack()];
  getTracks() {
    return this.tracks;
  }
}

class FakeAnalyser {
  fftSize = 0;
  level = 0;
  connect = vi.fn();
  disconnect = vi.fn();
  getFloatTimeDomainData(buffer: Float32Array) {
    buffer.fill(this.level);
  }
}

class FakeGain {
  gain = { value: 1 };
  connect = vi.fn();
  disconnect = vi.fn();
}

class FakeScriptProcessor {
  onaudioprocess:
    | ((event: { inputBuffer: { getChannelData: (channel: number) => Float32Array } }) => void)
    | null = null;
  connect = vi.fn();
  disconnect = vi.fn();

  emit(samples: Float32Array) {
    this.onaudioprocess?.({ inputBuffer: { getChannelData: () => samples } });
  }
}

class FakeAudioContext {
  static instances: FakeAudioContext[] = [];
  state = "suspended";
  sampleRate = 48000;
  destination = { kind: "destination" };
  analyser = new FakeAnalyser();
  gains: FakeGain[] = [];
  processors: FakeScriptProcessor[] = [];
  resume = vi.fn(async () => {
    this.state = "running";
  });
  close = vi.fn(async () => {
    this.state = "closed";
  });
  createMediaStreamSource = vi.fn(() => ({ connect: vi.fn(), disconnect: vi.fn() }));
  createAnalyser = vi.fn(() => this.analyser);
  createGain = vi.fn(() => {
    const gain = new FakeGain();
    this.gains.push(gain);
    return gain;
  });
  createScriptProcessor = vi.fn((_size: number, _inputs: number, _outputs: number) => {
    const processor = new FakeScriptProcessor();
    this.processors.push(processor);
    return processor;
  });

  constructor() {
    FakeAudioContext.instances.push(this);
  }
}

interface RecorderOptions {
  mimeType?: string;
}

class FakeMediaRecorder {
  static instances: FakeMediaRecorder[] = [];
  static supported: string[] = ["audio/webm;codecs=opus"];
  static isTypeSupported(type: string) {
    return FakeMediaRecorder.supported.includes(type);
  }
  state = "inactive";
  mimeType: string;
  ondataavailable: ((event: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  onerror: (() => void) | null = null;
  start = vi.fn((_timeslice?: number) => {
    this.state = "recording";
  });
  stop = vi.fn(() => {
    this.state = "inactive";
    queueMicrotask(() => this.onstop?.());
  });

  constructor(_stream: unknown, options?: RecorderOptions) {
    this.mimeType = options?.mimeType ?? "audio/webm";
    FakeMediaRecorder.instances.push(this);
  }

  emit(bytes: string) {
    this.ondataavailable?.({ data: new Blob([bytes], { type: this.mimeType }) });
  }

  emitError() {
    this.onerror?.();
  }
}

function mediaDevices(getUserMedia: ReturnType<typeof vi.fn>) {
  return { mediaDevices: { getUserMedia } } as unknown as Pick<Navigator, "mediaDevices">;
}

beforeEach(() => {
  FakeAudioContext.instances = [];
  FakeMediaRecorder.instances = [];
  FakeMediaRecorder.supported = ["audio/webm;codecs=opus"];
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("recorder format negotiation", () => {
  it("picks the first supported container in preference order", () => {
    expect(pickRecorderMimeType(FakeMediaRecorder as unknown as typeof MediaRecorder)).toBe(
      "audio/webm;codecs=opus",
    );
    FakeMediaRecorder.supported = ["audio/webm", "audio/mp4"];
    expect(pickRecorderMimeType(FakeMediaRecorder as unknown as typeof MediaRecorder)).toBe(
      "audio/webm",
    );
    FakeMediaRecorder.supported = ["audio/mp4"];
    expect(pickRecorderMimeType(FakeMediaRecorder as unknown as typeof MediaRecorder)).toBe(
      "audio/mp4",
    );
    FakeMediaRecorder.supported = ["audio/ogg;codecs=opus"];
    expect(pickRecorderMimeType(FakeMediaRecorder as unknown as typeof MediaRecorder)).toBe(
      "audio/ogg;codecs=opus",
    );
    FakeMediaRecorder.supported = [];
    expect(pickRecorderMimeType(FakeMediaRecorder as unknown as typeof MediaRecorder)).toBe("");
    const partial = {
      isTypeSupported: () => {
        throw new Error("unsupported");
      },
    } as unknown as typeof MediaRecorder;
    expect(pickRecorderMimeType(partial)).toBe("");
  });
});

describe("silence detection", () => {
  it("treats no samples, quiet samples, or too little active time as silent", () => {
    expect(isSilentTake([], 1000)).toBe(true);
    expect(
      isSilentTake(
        [
          { rms: 0.005, durationMs: 200 },
          { rms: 0.01, durationMs: 200 },
        ],
        400,
      ),
    ).toBe(true);
    expect(
      isSilentTake(
        [
          { rms: SILENCE_PEAK_THRESHOLD + 0.01, durationMs: 50 },
          { rms: 0.001, durationMs: 50 },
          { rms: 0.001, durationMs: 50 },
        ],
        150,
      ),
    ).toBe(true);
  });

  it("keeps a take with enough audible time above the floor", () => {
    expect(
      isSilentTake(
        [
          { rms: SILENCE_PEAK_THRESHOLD, durationMs: SILENCE_MIN_ACTIVE_MS - 1 },
          { rms: 0.2, durationMs: 1 },
        ],
        500,
      ),
    ).toBe(false);
    expect(isSilentTake([{ rms: 0.06, durationMs: 150 }], 150)).toBe(false);
  });
});

describe("dictation recorder", () => {
  it("records a take, reports levels, and releases every resource", async () => {
    vi.useFakeTimers();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const levels: number[] = [];
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
      onLevel: (level) => levels.push(level),
    });

    await recorder.start();
    expect(getUserMedia).toHaveBeenCalledWith({
      audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    const context = FakeAudioContext.instances[0];
    const media = FakeMediaRecorder.instances[0];
    if (!context || !media) throw new Error("the recorder did not open its resources");
    expect(context.resume).toHaveBeenCalledTimes(1);
    expect(media.start).toHaveBeenCalledWith(100);
    expect(media.mimeType).toBe("audio/webm;codecs=opus");
    context.analyser.level = 0.2;
    await vi.advanceTimersByTimeAsync(150);
    expect(levels.length).toBeGreaterThanOrEqual(2);
    expect(levels.at(-1)).toBeCloseTo(0.2, 5);

    media.emit("voice");
    const take = await recorder.stop();
    expect(take.blob.size).toBeGreaterThan(0);
    expect(take.mimeType).toBe("audio/webm");
    expect(take.silent).toBe(false);
    expect(take.durationMs).toBeGreaterThanOrEqual(140);
    expect(media.stop).toHaveBeenCalledTimes(1);
    expect(context.close).toHaveBeenCalledTimes(1);
    const stream = await getUserMedia.mock.results[0]?.value;
    expect(stream.tracks[0]?.stop).toHaveBeenCalledTimes(1);
  });

  it("marks a take silent only when the analyser measured silence", async () => {
    vi.useFakeTimers();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    await recorder.start();
    const context = FakeAudioContext.instances[0];
    if (!context) throw new Error("no audio context");
    context.analyser.level = 0;
    await vi.advanceTimersByTimeAsync(200);
    FakeMediaRecorder.instances[0]?.emit("silence");
    const take = await recorder.stop();
    expect(take.silent).toBe(true);
    expect(context.close).toHaveBeenCalledTimes(1);
  });

  it("degrades to a non-silent take when no analyser can run", async () => {
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
    });
    await recorder.start();
    FakeMediaRecorder.instances[0]?.emit("voice");
    const take = await recorder.stop();
    expect(take.silent).toBe(false);
    expect(take.mimeType).toBe("audio/webm");
  });

  it("constrains getUserMedia to the saved microphone and falls back on stale devices", async () => {
    localStorage.setItem("neha.voice.mic", "usb-mic");
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    await recorder.start();
    expect(getUserMedia).toHaveBeenCalledWith({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        deviceId: { exact: "usb-mic" },
      },
    });
    await recorder.cancel();

    localStorage.setItem("neha.voice.mic", "gone-mic");
    const fallback = vi
      .fn()
      .mockRejectedValueOnce(Object.assign(new Error("gone"), { name: "OverconstrainedError" }))
      .mockResolvedValueOnce(new FakeStream() as unknown as MediaStream);
    const second = createDictationRecorder({
      navigator: mediaDevices(fallback),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    await second.start();
    expect(fallback).toHaveBeenCalledTimes(2);
    expect(fallback.mock.calls[0]?.[0]).toEqual({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        deviceId: { exact: "gone-mic" },
      },
    });
    expect(fallback.mock.calls[1]?.[0]).toEqual({
      audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
    await second.cancel();
  });

  it("notifies when the microphone track ends mid-recording and still returns the take", async () => {
    const onInterrupted = vi.fn();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      onInterrupted,
    });
    await recorder.start();
    const stream = (await getUserMedia.mock.results[0]?.value) as FakeStream;
    stream.tracks[0]?.emitEnded();
    expect(onInterrupted).toHaveBeenCalledWith(null);

    FakeMediaRecorder.instances[0]?.emit("voice");
    const take = await recorder.stop();
    expect(take.silent).toBe(false);
    expect(take.blob.size).toBeGreaterThan(0);
  });

  it("reports a MediaRecorder error and fails a later stop cleanly", async () => {
    const onInterrupted = vi.fn();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
      onInterrupted,
    });
    await recorder.start();
    FakeMediaRecorder.instances[0]?.emitError();
    expect(onInterrupted).toHaveBeenCalledTimes(1);
    expect(onInterrupted.mock.calls[0]?.[0]).toMatchObject({
      name: "DictationRecorderError",
      kind: "recording",
    });
    await expect(recorder.stop()).rejects.toMatchObject({ kind: "recording" });
    const stream = (await getUserMedia.mock.results[0]?.value) as FakeStream;
    expect(stream.tracks[0]?.stop).toHaveBeenCalledTimes(1);
  });

  it("maps a refused microphone to permission and closes the context", async () => {
    const denied = Object.assign(new Error("denied"), { name: "NotAllowedError" });
    const getUserMedia = vi.fn(async () => {
      throw denied;
    });
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    await expect(recorder.start()).rejects.toMatchObject({
      name: "DictationRecorderError",
      kind: "permission",
    });
    expect(FakeAudioContext.instances[0]?.resume).toHaveBeenCalledTimes(1);
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
    expect(FakeMediaRecorder.instances).toHaveLength(0);
  });

  it("cancels a recording and releases the stream and context", async () => {
    vi.useFakeTimers();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    await recorder.start();
    await vi.advanceTimersByTimeAsync(100);
    await recorder.cancel();
    const context = FakeAudioContext.instances[0];
    const stream = await getUserMedia.mock.results[0]?.value;
    expect(stream.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(context?.close).toHaveBeenCalledTimes(1);
    expect(FakeMediaRecorder.instances[0]?.stop).toHaveBeenCalledTimes(1);
    await recorder.cancel();
    expect(stream.tracks[0]?.stop).toHaveBeenCalledTimes(1);
  });

  it("cancels while permission is pending and releases the late stream", async () => {
    let resolveStream: (stream: MediaStream) => void = () => {};
    const pending = new Promise<MediaStream>((resolve) => {
      resolveStream = resolve;
    });
    const getUserMedia = vi.fn(() => pending);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    const started = recorder.start();
    const outcome = started.then(
      () => null,
      (reason: unknown) => reason,
    );
    await recorder.cancel();
    const stream = new FakeStream();
    resolveStream(stream as unknown as MediaStream);
    const failure = await outcome;
    expect(failure).toBeInstanceOf(DictationRecorderError);
    expect(stream.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(FakeMediaRecorder.instances).toHaveLength(0);
  });

  it("creates and resumes the AudioContext before getUserMedia resolves", async () => {
    let resolveStream: (stream: MediaStream) => void = () => {};
    const pending = new Promise<MediaStream>((resolve) => {
      resolveStream = resolve;
    });
    const getUserMedia = vi.fn(() => pending);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
    });
    const started = recorder.start();
    expect(getUserMedia).toHaveBeenCalledTimes(1);
    expect(FakeAudioContext.instances).toHaveLength(1);
    expect(FakeAudioContext.instances[0]?.resume).toHaveBeenCalledTimes(1);
    resolveStream(new FakeStream() as unknown as MediaStream);
    await started;
    await recorder.cancel();
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
  });

  it("captures resampled 16 kHz Int16LE PCM after local speech is confirmed", async () => {
    vi.useFakeTimers();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const pcm: ArrayBuffer[] = [];
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
      onPcm: (frame) => pcm.push(frame),
    });
    await recorder.start();
    expect(recorder.pcmAvailable).toBe(true);
    const context = FakeAudioContext.instances[0];
    const processor = context?.processors[0];
    if (!context || !processor) throw new Error("no PCM processor");
    expect(processor.connect).toHaveBeenCalledWith(context.gains[0]);
    expect(context.gains[0]?.gain.value).toBe(0);

    // Quiet frames stay buffered; no PCM reaches the streaming callback yet.
    const quiet = new Float32Array(4800);
    processor.emit(quiet);
    expect(pcm).toEqual([]);

    // Three 50 ms loud analyser samples confirm speech (>=120 ms active) and
    // release the buffered PCM plus every following chunk.
    context.analyser.level = 0.2;
    await vi.advanceTimersByTimeAsync(160);
    expect(pcm).toHaveLength(1);
    const firstFrame = pcm[0];
    if (!firstFrame) throw new Error("no buffered PCM frame");
    const first = new Int16Array(firstFrame);
    expect(first).toHaveLength(1600); // 4800 frames at 48 kHz -> 100 ms at 16 kHz
    expect(first[0]).toBe(0);

    const loud = new Float32Array(4800);
    loud.fill(0.5);
    processor.emit(loud);
    expect(pcm).toHaveLength(2);
    const secondFrame = pcm[1];
    if (!secondFrame) throw new Error("no live PCM frame");
    const second = new Int16Array(secondFrame);
    expect(second).toHaveLength(1600);
    expect(second[0]).toBeCloseTo(16384, -1);
    expect(processor.onaudioprocess).not.toBeNull();

    await recorder.cancel();
    expect(processor.onaudioprocess).toBeNull();
    expect(processor.disconnect).toHaveBeenCalled();
    expect(context.gains[0]?.disconnect).toHaveBeenCalled();
  });

  it("does not emit PCM for a silent take and releases the PCM nodes", async () => {
    vi.useFakeTimers();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const pcm: ArrayBuffer[] = [];
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      AudioContext: FakeAudioContext as unknown as typeof AudioContext,
      onPcm: (frame) => pcm.push(frame),
    });
    await recorder.start();
    const context = FakeAudioContext.instances[0];
    const processor = context?.processors[0];
    if (!context || !processor) throw new Error("no PCM processor");
    context.analyser.level = 0;
    processor.emit(new Float32Array(4800));
    await vi.advanceTimersByTimeAsync(250);
    FakeMediaRecorder.instances[0]?.emit("silence");
    const take = await recorder.stop();
    expect(take.silent).toBe(true);
    expect(pcm).toEqual([]);
    expect(processor.onaudioprocess).toBeNull();
    expect(context.gains[0]?.disconnect).toHaveBeenCalled();
  });

  it("uses a primed AudioContext handed in by the caller and closes it on release", async () => {
    const context = new FakeAudioContext();
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: FakeMediaRecorder as unknown as typeof MediaRecorder,
      audioContext: context as unknown as AudioContext,
    });
    await recorder.start();
    expect(FakeAudioContext.instances).toHaveLength(1);
    expect(context.resume).not.toHaveBeenCalled();
    FakeMediaRecorder.instances[0]?.emit("voice");
    await recorder.stop();
    expect(context.close).toHaveBeenCalledTimes(1);
  });

  it("rejects stop() cleanly when MediaRecorder emits error during stopping", async () => {
    const getUserMedia = vi.fn(async () => new FakeStream() as unknown as MediaStream);
    class HangingStopMediaRecorder extends FakeMediaRecorder {
      override stop = vi.fn(() => {
        // Simulate a MediaRecorder whose `onerror` fires instead of `onstop`.
        this.state = "inactive";
        queueMicrotask(() => this.emitError());
      });
    }
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: HangingStopMediaRecorder as unknown as typeof MediaRecorder,
    });
    await recorder.start();
    await expect(recorder.stop()).rejects.toMatchObject({
      name: "DictationRecorderError",
      kind: "recording",
    });
  });

  it("waits for the final MediaRecorder chunk if the mic track ends during stop()", async () => {
    const stream = new FakeStream();
    const getUserMedia = vi.fn(async () => stream as unknown as MediaStream);
    class DelayedStopMediaRecorder extends FakeMediaRecorder {
      override stop = vi.fn(() => {
        this.state = "inactive";
        // Track ends before MediaRecorder flushes its final chunk + onstop.
        stream.tracks[0]?.emitEnded();
        queueMicrotask(() => {
          this.emit("final-chunk");
          this.onstop?.();
        });
      });
    }
    const recorder = createDictationRecorder({
      navigator: mediaDevices(getUserMedia),
      MediaRecorder: DelayedStopMediaRecorder as unknown as typeof MediaRecorder,
    });
    await recorder.start();
    const take = await recorder.stop();
    expect(await take.blob.text()).toBe("final-chunk");
  });
});
