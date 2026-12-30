import { flush as flushSolid } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { claimAudioChannel } from "./coordinator";
import {
  clearVoiceCallFailure,
  createVoiceSession,
  currentVoiceSession,
  openVoiceSession,
  stopVoiceSession,
  VOICE_SESSION_BARGE_ACK_TIMEOUT_MS,
  VOICE_SESSION_CAPTURE_RATE,
  VOICE_SESSION_FINAL_TIMEOUT_MS,
  VOICE_SESSION_HANDSHAKE_TIMEOUT_MS,
  VOICE_SESSION_PING_INTERVAL_MS,
  VOICE_SESSION_PLAYBACK_RATE,
  type VoiceSession,
  type VoiceSessionCallbacks,
  type VoiceSessionOptions,
  type VoiceTransport,
  voiceCallSummary,
  voiceSessionUrl,
} from "./voiceSession";

class FakeTransport implements VoiceTransport {
  binaryType = "";
  readonly sent: Array<string | ArrayBuffer> = [];
  closed = false;
  onopen: VoiceTransport["onopen"] = null;
  onmessage: VoiceTransport["onmessage"] = null;
  onerror: VoiceTransport["onerror"] = null;
  onclose: VoiceTransport["onclose"] = null;

  open() {
    this.onopen?.(new Event("open"));
  }

  send(data: string | ArrayBuffer) {
    if (this.closed) throw new Error("the socket is closed");
    this.sent.push(data);
  }

  close() {
    this.closed = true;
  }

  message(value: unknown) {
    this.onmessage?.({ data: JSON.stringify(value) } as MessageEvent);
  }

  binary(bytes: ArrayBuffer | Uint8Array) {
    const data =
      bytes instanceof Uint8Array
        ? bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
        : bytes;
    this.onmessage?.({ data } as MessageEvent);
  }

  serverClose() {
    this.onclose?.({ code: 1006, reason: "" } as CloseEvent);
  }

  jsonFrames(): Array<Record<string, unknown>> {
    return this.sent
      .filter((frame): frame is string => typeof frame === "string")
      .map((frame) => JSON.parse(frame) as Record<string, unknown>);
  }

  binaryFrames(): ArrayBuffer[] {
    return this.sent.filter((frame): frame is ArrayBuffer => typeof frame !== "string");
  }
}

class FakeWorkletNode {
  static instances: FakeWorkletNode[] = [];
  readonly port = {
    onmessage: null as ((event: { data: unknown }) => void) | null,
    postMessage: vi.fn(),
  };
  onprocessorerror: (() => void) | null = null;
  connections: unknown[] = [];
  readonly name: string;

  constructor(
    readonly context: FakeContext,
    name: string,
    _options?: unknown,
  ) {
    this.name = name;
    FakeWorkletNode.instances.push(this);
  }

  connect(destination: unknown) {
    this.connections.push(destination);
  }

  disconnect() {
    this.connections = [];
  }
}

function fakeAudioBuffer(channels: Float32Array[], sampleRate = 24000): AudioBuffer {
  const length = channels[0]?.length ?? 0;
  return {
    length,
    numberOfChannels: channels.length,
    sampleRate,
    duration: length / sampleRate,
    getChannelData: (channel: number) => channels[channel] ?? new Float32Array(0),
    copyFromChannel: () => undefined,
    copyToChannel: () => undefined,
  } as unknown as AudioBuffer;
}

async function defaultDecode(bytes: Uint8Array): Promise<AudioBuffer> {
  const samples = new Float32Array(bytes.length);
  for (let index = 0; index < bytes.length; index += 1) {
    samples[index] = (bytes[index] ?? 0) / 255;
  }
  return fakeAudioBuffer([samples], 24000);
}

class FakeContext {
  static instances: FakeContext[] = [];
  // The playback context's decoder is what lets a session advertise MP3;
  // tests can turn it off to model an older browser.
  static decodeSupported = true;
  static decodeHandler: (bytes: Uint8Array) => Promise<AudioBuffer> = defaultDecode;
  readonly sampleRate: number;
  readonly destination = { kind: "context-destination" };
  readonly modules: string[] = [];
  readonly audioWorklet: { addModule: (url: string) => Promise<void> };
  readonly decodeAudioData?: ReturnType<typeof vi.fn>;
  readonly streamDestination = {
    kind: "stream-destination",
    stream: {
      getAudioTracks: () => [{ kind: "audio" }],
      getTracks: () => [{ kind: "audio", stop: vi.fn() }],
    },
  };
  readonly sources: Array<{
    connect: ReturnType<typeof vi.fn>;
    disconnect: ReturnType<typeof vi.fn>;
  }> = [];
  resumed = 0;
  closed = false;

  constructor(options?: { sampleRate?: number }) {
    this.sampleRate = options?.sampleRate ?? 44100;
    if (FakeContext.decodeSupported) {
      this.decodeAudioData = vi.fn(async (buffer: ArrayBuffer) =>
        FakeContext.decodeHandler(new Uint8Array(buffer)),
      );
    }
    const modules = this.modules;
    this.audioWorklet = {
      addModule: vi.fn(async (url: string) => {
        modules.push(url);
      }),
    };
    FakeContext.instances.push(this);
  }

  resume() {
    this.resumed += 1;
    return Promise.resolve();
  }

  close() {
    this.closed = true;
    return Promise.resolve();
  }

  createMediaStreamSource() {
    const source = { connect: vi.fn(), disconnect: vi.fn() };
    this.sources.push(source);
    return source;
  }

  createMediaStreamDestination() {
    return this.streamDestination;
  }
}

class FakePeer {
  static instances: FakePeer[] = [];
  static connectOnAnswer = true;
  static failOnAnswer = false;

  onicecandidate: ((event: { candidate: unknown }) => void) | null = null;
  ontrack: ((event: { streams: MediaStream[]; track: unknown }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;
  oniceconnectionstatechange: (() => void) | null = null;
  connectionState = "new";
  iceConnectionState = "new";
  closed = false;
  tracks: Array<{ track: unknown; stream: unknown }> = [];

  constructor(readonly config?: RTCConfiguration) {
    FakePeer.instances.push(this);
  }

  addTrack(track: unknown, stream: unknown) {
    this.tracks.push({ track, stream });
  }

  async createOffer() {
    return { type: "offer" };
  }

  async setLocalDescription() {}

  async createAnswer() {
    return { type: "answer" };
  }

  async setRemoteDescription(description: { type?: string }) {
    if (description.type !== "answer") return;
    const offerer = FakePeer.instances[0];
    const answerer = FakePeer.instances[1];
    if (!offerer || !answerer) return;
    if (FakePeer.failOnAnswer) {
      offerer.connectionState = "failed";
      offerer.onconnectionstatechange?.();
      return;
    }
    if (!FakePeer.connectOnAnswer) return;
    const sent = offerer.tracks[0];
    answerer.ontrack?.({ streams: [sent?.stream as MediaStream], track: { kind: "audio" } });
    offerer.connectionState = "connected";
    offerer.oniceconnectionstatechange?.();
    offerer.onconnectionstatechange?.();
  }

  async addIceCandidate() {}

  close() {
    this.closed = true;
    this.connectionState = "closed";
  }
}

interface CallbackMocks {
  onPhase: ReturnType<typeof vi.fn>;
  onState: ReturnType<typeof vi.fn>;
  onTranscript: ReturnType<typeof vi.fn>;
  onTranscriptClear: ReturnType<typeof vi.fn>;
  onWaiting: ReturnType<typeof vi.fn>;
  onError: ReturnType<typeof vi.fn>;
  onLevel: ReturnType<typeof vi.fn>;
  onMode: ReturnType<typeof vi.fn>;
  onMute: ReturnType<typeof vi.fn>;
  onEngineChanged: ReturnType<typeof vi.fn>;
  onScreenControl: ReturnType<typeof vi.fn>;
  onReady: ReturnType<typeof vi.fn>;
  onAec: ReturnType<typeof vi.fn>;
  onClose: ReturnType<typeof vi.fn>;
}

interface Env {
  session: VoiceSession;
  transport: FakeTransport;
  callbacks: CallbackMocks;
  transportFactory: ReturnType<typeof vi.fn>;
  getUserMedia: ReturnType<typeof vi.fn>;
  tracks: Array<{ stop: ReturnType<typeof vi.fn> }>;
  audio: {
    srcObject: unknown;
    play: ReturnType<typeof vi.fn>;
    pause: ReturnType<typeof vi.fn>;
  };
}

function makeCallbacks(): CallbackMocks {
  return {
    onPhase: vi.fn(),
    onState: vi.fn(),
    onTranscript: vi.fn(),
    onTranscriptClear: vi.fn(),
    onWaiting: vi.fn(),
    onError: vi.fn(),
    onLevel: vi.fn(),
    onMode: vi.fn(),
    onMute: vi.fn(),
    onEngineChanged: vi.fn(),
    onScreenControl: vi.fn(),
    onReady: vi.fn(),
    onAec: vi.fn(),
    onClose: vi.fn(),
  };
}

function setup(overrides: Partial<VoiceSessionOptions> & { useSingleton?: boolean } = {}): Env {
  const { useSingleton, ...sessionOverrides } = overrides;
  const transport = new FakeTransport();
  const callbacks = makeCallbacks();
  const transportFactory = vi.fn(() => transport);
  const tracks = [{ stop: vi.fn() }];
  const mediaStream = {
    getTracks: () => tracks,
    getAudioTracks: () => tracks,
  } as unknown as MediaStream;
  const getUserMedia = vi.fn(async () => mediaStream);
  const audio = {
    srcObject: null as unknown,
    play: vi.fn(async () => {}),
    pause: vi.fn(),
  };
  const options: VoiceSessionOptions = {
    chatId: "chat 1",
    callbacks: callbacks as unknown as VoiceSessionCallbacks,
    location: { protocol: "https:", host: "space.example" },
    createTransport: transportFactory,
    AudioContext: FakeContext as unknown as typeof AudioContext,
    AudioWorkletNode: FakeWorkletNode as unknown as typeof AudioWorkletNode,
    mediaDevices: { getUserMedia } as unknown as Navigator["mediaDevices"],
    RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
    createAudio: () => audio as unknown as HTMLAudioElement,
    ...sessionOverrides,
  };
  const session = useSingleton ? openVoiceSession(options) : createVoiceSession(options);
  return { session, transport, callbacks, transportFactory, getUserMedia, tracks, audio };
}

const READY_FRAME = {
  type: "ready",
  stt: "gpt-4o-transcribe",
  tts: "tts-1",
  streaming_stt: true,
  tts_wire: "http",
  mode: "hands_free",
  server_vad: false,
};

async function flush(): Promise<void> {
  for (let turn = 0; turn < 40; turn += 1) await Promise.resolve();
}

async function open(env: Env, ready: Record<string, unknown> = {}): Promise<void> {
  const starting = env.session.start();
  env.transport.open();
  env.transport.message({ ...READY_FRAME, ...ready });
  await starting;
  await flush();
}

function worklet(name: string): FakeWorkletNode {
  const node = FakeWorkletNode.instances.find((instance) => instance.name === name);
  if (!node) throw new Error(`no ${name} worklet was created`);
  return node;
}

function pcmFrame(tag: number): ArrayBuffer {
  const buffer = new ArrayBuffer(640);
  new DataView(buffer).setInt16(0, tag, true);
  return buffer;
}

function emitCapture(level: number | null, pcm?: ArrayBuffer): void {
  const capture = worklet("neha-pcm-capture");
  if (level === null) {
    if (pcm !== undefined) {
      capture.port.onmessage?.({ data: { type: "frame", rms: 0, peak: 0, buffer: pcm } });
    }
    return;
  }
  // One capture frame carries its level and PCM together; the level-only
  // calls some tests use omit the buffer, which the session tolerates.
  capture.port.onmessage?.({
    data: { type: "frame", rms: level, peak: level, buffer: pcm },
  });
}

function serverAudio(seq: number, samples: number[]): ArrayBuffer {
  const buffer = new ArrayBuffer(4 + samples.length * 2);
  const view = new DataView(buffer);
  view.setUint32(0, seq, false);
  samples.forEach((sample, index) => {
    view.setInt16(4 + index * 2, sample, true);
  });
  return buffer;
}

function serverAudioBytes(seq: number, bytes: number[]): ArrayBuffer {
  const buffer = new ArrayBuffer(4 + bytes.length);
  const view = new DataView(buffer);
  view.setUint32(0, seq, false);
  bytes.forEach((byte, index) => {
    view.setUint8(4 + index, byte);
  });
  return buffer;
}

function playbackCalls(playback: FakeWorkletNode, type: string): Array<Record<string, unknown>> {
  return playback.port.postMessage.mock.calls
    .map(([message]) => message as Record<string, unknown>)
    .filter((message) => message.type === type);
}

beforeEach(() => {
  FakeWorkletNode.instances = [];
  FakeContext.instances = [];
  FakeContext.decodeSupported = true;
  FakeContext.decodeHandler = defaultDecode;
  FakePeer.instances = [];
  FakePeer.connectOnAnswer = true;
  FakePeer.failOnAnswer = false;
  vi.stubGlobal("RTCPeerConnection", undefined);
});

afterEach(() => {
  stopVoiceSession();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  FakeWorkletNode.instances = [];
  FakeContext.instances = [];
  FakePeer.instances = [];
});

describe("voice session transport", () => {
  it("builds the session URL from the page location", () => {
    expect(voiceSessionUrl("chat 1", { protocol: "https:", host: "space.example" })).toBe(
      "wss://space.example/api/voice/session?chat=chat%201&voice_protocol=2",
    );
    expect(voiceSessionUrl("abc", { protocol: "http:", host: "localhost:8080" })).toBe(
      "ws://localhost:8080/api/voice/session?chat=abc&voice_protocol=2",
    );
    expect(
      voiceSessionUrl(
        "chat 1",
        { protocol: "https:", host: "space.example" },
        {
          sttProviderId: "p openai",
          sttModelId: "m-stt",
          ttsProviderId: "p-tts",
          ttsModelId: "m-tts",
          voice: "nova",
          language: "zh-CN",
          locale: "zh-CN",
        },
      ),
    ).toBe(
      "wss://space.example/api/voice/session?chat=chat%201&voice_protocol=2&stt_provider=p%20openai&stt_model=m-stt&tts_provider=p-tts&tts_model=m-tts&voice=nova&language=zh-CN&locale=zh-CN",
    );
    // The locale is its own query key, encoded like every other preference.
    expect(
      voiceSessionUrl("abc", { protocol: "http:", host: "localhost:8080" }, { locale: "zh CN" }),
    ).toBe("ws://localhost:8080/api/voice/session?chat=abc&voice_protocol=2&locale=zh%20CN");
    // Unset or blank preferences leave no key behind, keeping the old Space's
    // query contract intact.
    expect(
      voiceSessionUrl(
        "abc",
        { protocol: "http:", host: "localhost:8080" },
        {
          sttProviderId: "",
          sttModelId: "  ",
          ttsProviderId: undefined,
          voice: "nova",
          locale: "   ",
        },
      ),
    ).toBe("ws://localhost:8080/api/voice/session?chat=abc&voice_protocol=2&voice=nova");
    // A new client names its mode so the Space can consider a native hands-free
    // engine; an older Space simply ignores the extra query keys.
    expect(
      voiceSessionUrl(
        "abc",
        { protocol: "http:", host: "localhost:8080" },
        { mode: "hands_free", voice: "nova" },
      ),
    ).toBe(
      "ws://localhost:8080/api/voice/session?chat=abc&voice_protocol=2&mode=hands_free&voice=nova",
    );
  });

  it("passes the Device speech preferences through the session URL", async () => {
    const env = setup({
      sttProviderId: "p-stt",
      sttModelId: "m-stt",
      ttsProviderId: "p-tts",
      ttsModelId: "m-tts",
      voice: "nova",
      language: "en-US",
      locale: "en-US",
    });
    await open(env);
    expect(env.transportFactory).toHaveBeenCalledWith(
      "wss://space.example/api/voice/session?chat=chat%201&voice_protocol=2&stt_provider=p-stt&stt_model=m-stt&tts_provider=p-tts&tts_model=m-tts&voice=nova&language=en-US&locale=en-US",
    );
    env.session.hangUp();
  });

  it("leaves the speech preference keys out of the URL when none are set", async () => {
    const env = setup();
    await open(env);
    expect(env.transportFactory).toHaveBeenCalledWith(
      "wss://space.example/api/voice/session?chat=chat%201&voice_protocol=2",
    );
    env.session.hangUp();
  });

  it("connects, greets, and starts 16 kHz capture inside the gesture stack", async () => {
    const env = setup();
    const starting = env.session.start();
    expect(FakeContext.instances.map((context) => context.sampleRate)).toEqual([
      VOICE_SESSION_CAPTURE_RATE,
      VOICE_SESSION_PLAYBACK_RATE,
    ]);
    expect(FakeContext.instances.every((context) => context.resumed === 1)).toBe(true);
    expect(env.transportFactory).toHaveBeenCalledWith(
      "wss://space.example/api/voice/session?chat=chat%201&voice_protocol=2",
    );
    expect(env.transport.binaryType).toBe("arraybuffer");
    env.transport.open();
    env.transport.message(READY_FRAME);
    await starting;
    await flush();

    const [captureContext, playbackContext] = FakeContext.instances;
    expect(captureContext?.modules).toEqual(["/pcm-capture.worklet.js"]);
    expect(playbackContext?.modules).toEqual(["/pcm-player.worklet.js"]);
    expect(env.getUserMedia).toHaveBeenCalledWith({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        channelCount: 1,
      },
    });
    expect(worklet("neha-pcm-capture").connections.length).toBeGreaterThan(0);
    expect(env.callbacks.onReady).toHaveBeenCalledWith({
      stt: "gpt-4o-transcribe",
      tts: "tts-1",
      streamingStt: true,
      ttsWire: "http",
      mode: "hands_free",
      serverVad: false,
      engine: "cascade",
    });
    expect(env.session.engine()).toBe("cascade");
    expect(env.callbacks.onPhase.mock.calls.map((call) => call[0])).toEqual([
      "connecting",
      "listening",
    ]);
    expect(env.callbacks.onAec).toHaveBeenCalledWith(true);
    expect(env.session.aecActive()).toBe(true);
    // The Space's echo filter relies on the client's real echo reference.
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "client_info",
      aec_active: true,
      audio_formats: ["pcm", "mp3"],
    });
    expect(env.session.phase()).toBe("listening");
    expect(worklet("neha-pcm-player").connections).toEqual([playbackContext?.streamDestination]);
  });

  it("adopts the Space default mode when the Device set none, and syncs a Device choice", async () => {
    const adopted = setup();
    await open(adopted, { mode: "push_to_talk" });
    expect(adopted.session.mode()).toBe("push_to_talk");
    expect(adopted.callbacks.onMode).toHaveBeenCalledWith("push_to_talk");
    expect(adopted.transport.jsonFrames().some((frame) => frame.type === "mode")).toBe(false);

    const chosen = setup({ mode: "push_to_talk" });
    await open(chosen, { mode: "hands_free" });
    expect(chosen.session.mode()).toBe("push_to_talk");
    expect(chosen.callbacks.onMode).not.toHaveBeenCalled();
    expect(chosen.transport.jsonFrames()).toContainEqual({
      type: "mode",
      mode: "push_to_talk",
    });

    chosen.session.setMode("hands_free");
    expect(chosen.session.mode()).toBe("hands_free");
    expect(chosen.callbacks.onMode).toHaveBeenCalledWith("hands_free");
    expect(chosen.transport.jsonFrames()).toContainEqual({
      type: "mode",
      mode: "hands_free",
    });
  });

  it("times out when the Space never answers the handshake", async () => {
    vi.useFakeTimers();
    const env = setup();
    const starting = env.session.start();
    env.transport.open();
    await vi.advanceTimersByTimeAsync(VOICE_SESSION_HANDSHAKE_TIMEOUT_MS);
    await starting;
    expect(env.callbacks.onError).toHaveBeenCalledWith({ kind: "timeout", recoverable: true });
    expect(env.callbacks.onClose).toHaveBeenCalledWith({
      reason: "failed",
      failure: { kind: "timeout", recoverable: true },
    });
    expect(env.transport.closed).toBe(true);
    expect(env.getUserMedia).not.toHaveBeenCalled();
  });

  it("keeps the relay alive with a ping every 25 seconds", async () => {
    vi.useFakeTimers();
    const env = setup();
    await open(env);
    await vi.advanceTimersByTimeAsync(VOICE_SESSION_PING_INTERVAL_MS);
    const pings = env.transport.jsonFrames().filter((frame) => frame.type === "ping");
    expect(pings).toEqual([{ type: "ping" }]);
    env.session.hangUp();
  });

  it("fails before opening the microphone when no speech model is connected", async () => {
    const env = setup();
    const starting = env.session.start();
    env.transport.open();
    env.transport.message({
      type: "error",
      code: "no_model",
      message: "No speech-to-text Model is connected yet.",
    });
    await starting;
    expect(env.getUserMedia).not.toHaveBeenCalled();
    expect(env.callbacks.onError).toHaveBeenCalledWith({
      kind: "no-model",
      message: "No speech-to-text Model is connected yet.",
      recoverable: false,
    });
    expect(env.callbacks.onClose).toHaveBeenCalledWith({
      reason: "failed",
      failure: {
        kind: "no-model",
        message: "No speech-to-text Model is connected yet.",
        recoverable: false,
      },
    });
    expect(env.transport.closed).toBe(true);
    expect(env.session.phase()).toBe("failed");
    expect(FakeContext.instances.every((context) => context.closed)).toBe(true);
  });

  it("reports a rejected socket before ready as a failed session", async () => {
    const env = setup();
    const starting = env.session.start();
    env.transport.open();
    env.transport.serverClose();
    await starting;
    expect(env.callbacks.onError).toHaveBeenCalledWith({ kind: "network", recoverable: true });
    expect(env.callbacks.onClose).toHaveBeenCalledWith({
      reason: "failed",
      failure: { kind: "network", recoverable: true },
    });
    expect(env.session.phase()).toBe("failed");
  });

  it("reports an unexpected close during the conversation and releases the microphone", async () => {
    const env = setup();
    await open(env);
    env.transport.serverClose();
    await flush();
    expect(env.callbacks.onError).toHaveBeenCalledWith({ kind: "network", recoverable: true });
    expect(env.callbacks.onClose).toHaveBeenCalledWith({
      reason: "closed",
      failure: { kind: "network", recoverable: true },
    });
    expect(env.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(env.session.phase()).toBe("failed");
  });

  it("keeps a recoverable server error from ending the session", async () => {
    const env = setup();
    await open(env);
    env.transport.message({ type: "error", code: "stt_failed", message: "No speech" });
    await flush();
    expect(env.callbacks.onError).toHaveBeenCalledWith({
      kind: "stt-failed",
      message: "No speech",
      recoverable: true,
    });
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(env.transport.closed).toBe(false);
    expect(env.session.phase()).toBe("listening");
  });
});

describe("reactive voice call summary", () => {
  it("marks a freshly opened session active before start and idle after close", () => {
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "idle",
      muted: false,
      chatId: null,
    });
    const env = setup({ useSingleton: true });
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: true,
      phase: "idle",
      muted: false,
      chatId: "chat 1",
    });
    env.session.hangUp();
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "idle",
      muted: false,
      chatId: null,
    });
  });

  it("keeps a fatal close visible as failed for surfaces outside the Chat", async () => {
    const env = setup({ useSingleton: true });
    await open(env);
    expect(voiceCallSummary().active).toBe(true);
    env.transport.serverClose();
    await flush();
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "failed",
      muted: false,
      chatId: null,
    });

    // Clearing the failure directly or stopping with no active session resets
    // the summary to idle so it never sticks in the Companion Bar.
    clearVoiceCallFailure();
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "idle",
      muted: false,
      chatId: null,
    });

    const second = setup({ useSingleton: true });
    await open(second);
    second.transport.serverClose();
    await flush();
    expect(voiceCallSummary().phase).toBe("failed");

    stopVoiceSession();
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "idle",
      muted: false,
      chatId: null,
    });

    // An active call is untouched by clearVoiceCallFailure.
    const live = setup({ useSingleton: true });
    await open(live);
    clearVoiceCallFailure();
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: true,
      phase: "listening",
      muted: false,
      chatId: "chat 1",
    });
    live.session.hangUp();
  });

  it("tracks phase, mute, and replacement sessions until the current call closes", async () => {
    const first = setup({ useSingleton: true });
    await open(first);
    expect(voiceCallSummary()).toEqual({
      active: true,
      phase: "listening",
      muted: false,
      chatId: "chat 1",
    });

    first.transport.message({ type: "state", state: "speaking" });
    flushSolid();
    expect(voiceCallSummary().phase).toBe("speaking");
    first.session.setMuted(true);
    flushSolid();
    expect(voiceCallSummary().muted).toBe(true);

    const second = setup({ useSingleton: true, chatId: "chat 2" });
    await open(second);
    expect(first.callbacks.onClose).toHaveBeenCalledWith({ reason: "hangup" });
    expect(voiceCallSummary()).toEqual({
      active: true,
      phase: "listening",
      muted: false,
      chatId: "chat 2",
    });

    stopVoiceSession();
    flushSolid();
    expect(voiceCallSummary()).toEqual({
      active: false,
      phase: "idle",
      muted: false,
      chatId: null,
    });
  });
});

describe("microphone selection", () => {
  const defaultAudio = {
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
    channelCount: 1,
  };

  it("opens the saved microphone device with an exact constraint", async () => {
    localStorage.setItem("neha.voice.mic", "usb-mic");
    const env = setup();
    await open(env);
    expect(env.getUserMedia).toHaveBeenCalledWith({
      audio: { ...defaultAudio, deviceId: { exact: "usb-mic" } },
    });
    env.session.hangUp();
  });

  it("falls back to the default microphone and clears a stale saved device", async () => {
    localStorage.setItem("neha.voice.mic", "gone-mic");
    const env = setup();
    env.getUserMedia.mockRejectedValueOnce(
      Object.assign(new Error("gone"), { name: "OverconstrainedError" }),
    );
    await open(env);
    expect(env.getUserMedia).toHaveBeenCalledTimes(2);
    expect(env.getUserMedia.mock.calls[0]?.[0]).toEqual({
      audio: { ...defaultAudio, deviceId: { exact: "gone-mic" } },
    });
    expect(env.getUserMedia.mock.calls[1]?.[0]).toEqual({ audio: defaultAudio });
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
    expect(env.session.phase()).toBe("listening");
    expect(env.session.aecActive()).toBe(true);
    env.session.hangUp();
  });

  it("hot-switches the live capture to another microphone without ending the call", async () => {
    const env = setup();
    await open(env);
    const oldNode = worklet("neha-pcm-capture");
    const captureContext = FakeContext.instances[0];
    const peersBefore = FakePeer.instances.length;
    const secondTrack = { stop: vi.fn() };
    const secondStream = {
      getTracks: () => [secondTrack],
      getAudioTracks: () => [secondTrack],
    } as unknown as MediaStream;
    env.getUserMedia.mockResolvedValueOnce(secondStream);

    expect(await env.session.setInputDevice("mic-usb")).toEqual({
      ok: true,
      deviceId: "mic-usb",
    });
    expect(env.getUserMedia).toHaveBeenLastCalledWith({
      audio: { ...defaultAudio, deviceId: { exact: "mic-usb" } },
    });
    expect(env.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(secondTrack.stop).not.toHaveBeenCalled();
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-usb");
    expect(oldNode.port.onmessage).toBeNull();
    expect(oldNode.connections).toEqual([]);
    expect(captureContext?.sources[0]?.disconnect).toHaveBeenCalledTimes(1);

    const captureNodes = FakeWorkletNode.instances.filter(
      (instance) => instance.name === "neha-pcm-capture",
    );
    expect(captureNodes).toHaveLength(2);
    expect(captureNodes[1]?.connections.length).toBeGreaterThan(0);
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(env.callbacks.onError).not.toHaveBeenCalled();
    expect(env.transport.closed).toBe(false);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.mode()).toBe("hands_free");
    expect(env.session.aecActive()).toBe(true);
    // Loopback AEC was not rebuilt, and the old node can no longer inject frames.
    expect(FakePeer.instances.length).toBe(peersBefore);
    const before = env.transport.binaryFrames().length;
    oldNode.port.onmessage?.({
      data: { type: "frame", rms: 0.2, peak: 0.2, buffer: pcmFrame(99) },
    });
    expect(env.transport.binaryFrames()).toHaveLength(before);

    // The new capture still drives the same session and VAD.
    const frame = (tag: number) => ({
      data: { type: "frame", rms: 0.2, peak: 0.2, buffer: pcmFrame(tag) },
    });
    captureNodes[1]?.port.onmessage?.(frame(1));
    captureNodes[1]?.port.onmessage?.(frame(2));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    expect(env.transport.binaryFrames().length).toBeGreaterThan(before);
    env.session.hangUp();
  });

  it("ignores an earlier in-flight switch when a newer device is chosen", async () => {
    const env = setup();
    await open(env);
    const firstTrack = { stop: vi.fn() };
    const firstStream = {
      getTracks: () => [firstTrack],
      getAudioTracks: () => [firstTrack],
    } as unknown as MediaStream;
    const secondTrack = { stop: vi.fn() };
    const secondStream = {
      getTracks: () => [secondTrack],
      getAudioTracks: () => [secondTrack],
    } as unknown as MediaStream;
    let resolveFirst: (stream: MediaStream) => void = () => {};
    const firstPending = new Promise<MediaStream>((resolve) => {
      resolveFirst = resolve;
    });
    env.getUserMedia.mockImplementationOnce(() => firstPending).mockResolvedValueOnce(secondStream);

    const firstSwitch = env.session.setInputDevice("mic-first");
    await Promise.resolve();
    expect(await env.session.setInputDevice("mic-second")).toEqual({
      ok: true,
      deviceId: "mic-second",
    });
    resolveFirst(firstStream);
    expect(await firstSwitch).toEqual({ ok: false, deviceId: "mic-second" });

    expect(firstTrack.stop).toHaveBeenCalledTimes(1);
    expect(secondTrack.stop).not.toHaveBeenCalled();
    expect(env.callbacks.onError).not.toHaveBeenCalled();
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(env.transport.closed).toBe(false);
    expect(env.getUserMedia).toHaveBeenCalledTimes(3);
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-second");
    expect(
      FakeWorkletNode.instances.filter((instance) => instance.name === "neha-pcm-capture"),
    ).toHaveLength(2);
    env.session.hangUp();
  });

  it("keeps the old capture, preference, and reports a recoverable failure when a switch fails", async () => {
    localStorage.setItem("neha.voice.mic", "mic-old");
    const env = setup();
    await open(env);
    const oldNode = worklet("neha-pcm-capture");
    const captureContext = FakeContext.instances[0];
    env.getUserMedia.mockRejectedValueOnce(
      Object.assign(new Error("busy"), { name: "NotReadableError" }),
    );

    expect(await env.session.setInputDevice("mic-busy")).toEqual({
      ok: false,
      deviceId: "mic-old",
    });
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-old");
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "recording",
      recoverable: true,
    });
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(env.tracks[0]?.stop).not.toHaveBeenCalled();
    expect(oldNode.port.onmessage).not.toBeNull();
    expect(oldNode.connections.length).toBeGreaterThan(0);
    expect(captureContext?.sources[0]?.disconnect).not.toHaveBeenCalled();
    expect(
      FakeWorkletNode.instances.filter((instance) => instance.name === "neha-pcm-capture"),
    ).toHaveLength(1);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.aecActive()).toBe(true);

    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    env.session.hangUp();
  });

  it("falls back to the default input on a stale live switch and clears the preference", async () => {
    const env = setup();
    await open(env);
    const secondTrack = { stop: vi.fn() };
    const secondStream = {
      getTracks: () => [secondTrack],
      getAudioTracks: () => [secondTrack],
    } as unknown as MediaStream;
    env.getUserMedia
      .mockRejectedValueOnce(Object.assign(new Error("gone"), { name: "NotFoundError" }))
      .mockResolvedValueOnce(secondStream);

    expect(await env.session.setInputDevice("gone-mic")).toEqual({
      ok: true,
      deviceId: null,
    });
    expect(env.getUserMedia).toHaveBeenLastCalledWith({ audio: defaultAudio });
    expect(env.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(secondTrack.stop).not.toHaveBeenCalled();
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(env.session.phase()).toBe("listening");
    env.session.hangUp();
  });

  it("discards a stale missing-device failure without clearing a newer preference or opening the default input", async () => {
    const env = setup();
    await open(env);
    const secondTrack = { stop: vi.fn() };
    const secondStream = {
      getTracks: () => [secondTrack],
      getAudioTracks: () => [secondTrack],
    } as unknown as MediaStream;
    let rejectFirst: (error: unknown) => void = () => {};
    const firstPending = new Promise<MediaStream>((_, reject) => {
      rejectFirst = reject;
    });
    env.getUserMedia.mockImplementationOnce(() => firstPending).mockResolvedValueOnce(secondStream);

    const firstSwitch = env.session.setInputDevice("mic-first");
    await Promise.resolve();
    expect(await env.session.setInputDevice("mic-second")).toEqual({
      ok: true,
      deviceId: "mic-second",
    });
    rejectFirst(Object.assign(new Error("gone"), { name: "OverconstrainedError" }));
    expect(await firstSwitch).toEqual({ ok: false, deviceId: "mic-second" });

    expect(env.getUserMedia).toHaveBeenCalledTimes(3);
    expect(env.getUserMedia.mock.calls.map((call) => call[0])).toEqual([
      { audio: defaultAudio },
      { audio: { ...defaultAudio, deviceId: { exact: "mic-first" } } },
      { audio: { ...defaultAudio, deviceId: { exact: "mic-second" } } },
    ]);
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-second");
    expect(secondTrack.stop).not.toHaveBeenCalled();
    expect(env.callbacks.onError).not.toHaveBeenCalled();
    expect(env.session.phase()).toBe("listening");
    env.session.hangUp();
  });

  it("does not clear a newer preference when a stale-device fallback succeeds after it changed", async () => {
    const env = setup();
    await open(env);
    const secondTrack = { stop: vi.fn() };
    const secondStream = {
      getTracks: () => [secondTrack],
      getAudioTracks: () => [secondTrack],
    } as unknown as MediaStream;
    let resolveFallback: (stream: MediaStream) => void = () => {};
    const fallbackPending = new Promise<MediaStream>((resolve) => {
      resolveFallback = resolve;
    });
    env.getUserMedia
      .mockRejectedValueOnce(Object.assign(new Error("gone"), { name: "NotFoundError" }))
      .mockImplementationOnce(() => fallbackPending);

    const switching = env.session.setInputDevice("gone-mic");
    await flush();
    localStorage.setItem("neha.voice.mic", "mic-newer");
    resolveFallback(secondStream);
    expect(await switching).toEqual({ ok: true, deviceId: null });
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-newer");
    expect(secondTrack.stop).not.toHaveBeenCalled();
    expect(env.callbacks.onError).not.toHaveBeenCalled();
    env.session.hangUp();
  });

  it("hot-switches to the default microphone when the active track ends mid-call, without firing on intentional switch or hangUp", async () => {
    const makeTrack = () => {
      const listeners = new Set<() => void>();
      const track = {
        stop: vi.fn(() => {
          // Real browsers may fire ended or not; an intentional stop must never trigger fallback.
          for (const listener of [...listeners]) listener();
        }),
        addEventListener: vi.fn((event: string, cb: () => void) => {
          if (event === "ended") listeners.add(cb);
        }),
        removeEventListener: vi.fn((event: string, cb: () => void) => {
          if (event === "ended") listeners.delete(cb);
        }),
        emitEnded: () => {
          for (const listener of [...listeners]) {
            listeners.delete(listener);
            listener();
          }
        },
      };
      return track;
    };

    localStorage.setItem("neha.voice.mic", "mic-usb");
    const usbTrack = makeTrack();
    const usbStream = {
      getTracks: () => [usbTrack],
      getAudioTracks: () => [usbTrack],
    } as unknown as MediaStream;
    const defaultTrack = makeTrack();
    const defaultStream = {
      getTracks: () => [defaultTrack],
      getAudioTracks: () => [defaultTrack],
    } as unknown as MediaStream;
    const manualTrack = makeTrack();
    const manualStream = {
      getTracks: () => [manualTrack],
      getAudioTracks: () => [manualTrack],
    } as unknown as MediaStream;

    const env = setup();
    env.getUserMedia
      .mockResolvedValueOnce(usbStream)
      .mockResolvedValueOnce(defaultStream)
      .mockResolvedValueOnce(manualStream);
    await open(env);
    expect(env.getUserMedia).toHaveBeenCalledTimes(1);

    // Mid-call unplug emits "ended" on the live track and switches to the OS default.
    usbTrack.emitEnded();
    await flush();
    expect(env.getUserMedia).toHaveBeenCalledTimes(2);
    expect(env.getUserMedia.mock.calls[1]?.[0]).toEqual({ audio: defaultAudio });
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
    expect(env.session.phase()).toBe("listening");

    // Intentional switch unwatches the old track before stopping it, so no extra fallback runs.
    expect(await env.session.setInputDevice("mic-manual")).toEqual({
      ok: true,
      deviceId: "mic-manual",
    });
    expect(env.getUserMedia).toHaveBeenCalledTimes(3);
    expect(defaultTrack.stop).toHaveBeenCalledTimes(1);

    // Intentional hangUp unwatches the track before stopping it, so no extra fallback runs.
    env.session.hangUp();
    await flush();
    expect(env.getUserMedia).toHaveBeenCalledTimes(3);
    expect(manualTrack.stop).toHaveBeenCalledTimes(1);
  });

  it("stops after one automatic fallback when the fallback default track also ends", async () => {
    const makeTrack = () => {
      const listeners = new Set<() => void>();
      return {
        stop: vi.fn(),
        addEventListener: vi.fn((event: string, cb: () => void) => {
          if (event === "ended") listeners.add(cb);
        }),
        removeEventListener: vi.fn((event: string, cb: () => void) => {
          if (event === "ended") listeners.delete(cb);
        }),
        emitEnded: () => {
          for (const listener of [...listeners]) {
            listeners.delete(listener);
            listener();
          }
        },
      };
    };

    const initialTrack = makeTrack();
    const initialStream = {
      getTracks: () => [initialTrack],
      getAudioTracks: () => [initialTrack],
    } as unknown as MediaStream;
    const fallbackTrack = makeTrack();
    const fallbackStream = {
      getTracks: () => [fallbackTrack],
      getAudioTracks: () => [fallbackTrack],
    } as unknown as MediaStream;

    const env = setup();
    env.getUserMedia.mockResolvedValueOnce(initialStream).mockResolvedValueOnce(fallbackStream);
    await open(env);

    initialTrack.emitEnded();
    await flush();
    expect(env.getUserMedia).toHaveBeenCalledTimes(2);
    expect(env.callbacks.onError).not.toHaveBeenCalled();

    // If the fallback default track also ends, emit a recoverable error instead of looping.
    fallbackTrack.emitEnded();
    await flush();
    expect(env.getUserMedia).toHaveBeenCalledTimes(2);
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "recording",
      recoverable: true,
    });
    env.session.hangUp();
  });
});

describe("microphone hot-switch VAD state", () => {
  function secondStream() {
    const track = { stop: vi.fn() };
    const stream = {
      getTracks: () => [track],
      getAudioTracks: () => [track],
    } as unknown as MediaStream;
    return { track, stream };
  }

  function newestCapture(): FakeWorkletNode {
    const captures = FakeWorkletNode.instances.filter(
      (instance) => instance.name === "neha-pcm-capture",
    );
    const capture = captures.at(-1);
    if (!capture) throw new Error("no capture worklet was created");
    return capture;
  }

  function sendFrame(node: FakeWorkletNode, rms: number, tag: number): void {
    node.port.onmessage?.({
      data: { type: "frame", rms, peak: rms, buffer: pcmFrame(tag) },
    });
  }

  it("resets hands-free VAD counters and prebuffer on a live switch", async () => {
    const env = setup();
    await open(env);
    const incoming = secondStream();
    env.getUserMedia.mockResolvedValueOnce(incoming.stream);

    // One loud frame arms the two-frame confirmation and enters the pre-roll.
    emitCapture(0.2, pcmFrame(1));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    expect(await env.session.setInputDevice("mic-usb")).toEqual({
      ok: true,
      deviceId: "mic-usb",
    });
    const capture = newestCapture();
    // One post-switch loud frame must not inherit the pre-switch count or
    // pre-switch audio.
    sendFrame(capture, 0.2, 2);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);
    sendFrame(capture, 0.2, 3);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    expect(env.transport.binaryFrames()).toHaveLength(2);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.mode()).toBe("hands_free");
    env.session.hangUp();
  });

  it("resets the hands-free server-VAD noise gate on a live switch", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    const incoming = secondStream();
    env.getUserMedia.mockResolvedValueOnce(incoming.stream);

    // A loud frame opens the hangover, so a quiet frame would still pass if
    // the old room gate leaked into the new microphone.
    sendFrame(newestCapture(), 0.2, 1);
    expect(env.transport.binaryFrames()).toHaveLength(1);
    expect(await env.session.setInputDevice("mic-usb")).toEqual({
      ok: true,
      deviceId: "mic-usb",
    });
    const capture = newestCapture();
    sendFrame(capture, 0, 2);
    expect(env.transport.binaryFrames()).toHaveLength(1);
    sendFrame(capture, 0.2, 3);
    expect(env.transport.binaryFrames()).toHaveLength(2);
    expect(env.session.phase()).toBe("listening");
    env.session.hangUp();
  });

  it("keeps push-to-talk mode and an active held utterance across a live switch", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    env.session.pressStart();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "push_to_talk" });
    const incoming = secondStream();
    env.getUserMedia.mockResolvedValueOnce(incoming.stream);

    expect(await env.session.setInputDevice("mic-usb")).toEqual({
      ok: true,
      deviceId: "mic-usb",
    });
    expect(env.session.mode()).toBe("push_to_talk");
    expect(env.transport.jsonFrames().some((frame) => frame.type === "stop")).toBe(false);

    sendFrame(newestCapture(), 0.2, 1);
    expect(env.transport.binaryFrames()).toHaveLength(1);
    env.session.pressEnd();
    expect(env.transport.jsonFrames().some((frame) => frame.type === "stop")).toBe(true);
    expect(env.callbacks.onError).not.toHaveBeenCalled();
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    env.session.hangUp();
  });

  it("switches the microphone while muted without sending audio or losing the mute state", async () => {
    const env = setup();
    await open(env);
    env.session.setMuted(true);
    const incoming = secondStream();
    env.getUserMedia.mockResolvedValueOnce(incoming.stream);

    expect(await env.session.setInputDevice("mic-usb")).toEqual({
      ok: true,
      deviceId: "mic-usb",
    });
    expect(env.session.muted()).toBe(true);
    expect(env.session.phase()).toBe("listening");
    const capture = newestCapture();
    sendFrame(capture, 0.5, 1);
    sendFrame(capture, 0.5, 2);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    env.session.setMuted(false);
    sendFrame(capture, 0.2, 3);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    sendFrame(capture, 0.2, 4);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    expect(env.transport.binaryFrames()).toHaveLength(2);
    env.session.hangUp();
  });
});

describe("voice session capture and playback", () => {
  it("streams 16 kHz PCM after the energy gate opens a hands-free utterance and stops after silence", async () => {
    const env = setup();
    await open(env);
    const a = pcmFrame(1);
    const b = pcmFrame(2);
    const c = pcmFrame(3);
    const d = pcmFrame(4);

    // Silent frames sit in the pre-roll buffer and send nothing.
    emitCapture(0, a);
    emitCapture(0, b);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    // One loud frame is not enough; the second opens the utterance and the
    // buffered pre-roll precedes the triggering frame, after the start frame.
    emitCapture(0.2, c);
    expect(env.transport.binaryFrames()).toHaveLength(0);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    emitCapture(0.2, d);

    const starts = env.transport.jsonFrames().filter((frame) => frame.type === "start");
    expect(starts).toEqual([{ type: "start", mode: "hands_free" }]);
    expect(env.transport.binaryFrames()).toEqual([a, b, c, d]);

    // 40 quiet frames (800 ms) close the utterance.
    for (let frame = 0; frame < 39; frame += 1) emitCapture(0);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "stop")).toBe(false);
    emitCapture(0);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });

    // While quiet the next frame returns to the pre-roll and is not sent.
    emitCapture(0, pcmFrame(5));
    expect(env.transport.binaryFrames()).toHaveLength(4);
  });

  it("clears playback at once on barge-in and opens the new utterance", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Let me explain." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // Speaking over the Bot interrupts it: barge_in precedes the new start and
    // the player's queue is dropped immediately.
    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    const types = env.transport
      .jsonFrames()
      .map((frame) => frame.type)
      .filter((type) => type === "barge_in" || type === "start");
    expect(types).toEqual(["barge_in", "start"]);
    expect(playbackCalls(playback, "stop")).toHaveLength(1);

    // A stale audio frame for the interrupted sentence never reaches the player.
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);
  });

  it("plays 24 kHz speech frames by sequence, drains on audio_end, and drops stale frames", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");

    // No sentence has started: audio cannot play yet.
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);

    env.transport.message({ type: "speaking", seq: 2, text: "Hello there." });
    // A frame from an older sentence is dropped.
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);

    env.transport.binary(serverAudio(2, [0x4000, -0x4000]));
    const played = playbackCalls(playback, "pcm");
    expect(played).toHaveLength(1);
    const buffer = played[0]?.buffer as ArrayBuffer;
    expect(Array.from(new Float32Array(buffer))).toEqual([0.5, -0.5]);
    // The float buffer is transferred, not copied.
    const call = playback.port.postMessage.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "pcm",
    );
    expect(call?.[1]).toEqual([buffer]);

    // A sample split across two frames keeps its leftover byte.
    env.transport.message({ type: "speaking", seq: 3, text: "Split sample." });
    env.transport.binary(serverAudioBytes(3, [0x00, 0x40, 0x01]));
    env.transport.binary(serverAudioBytes(3, [0x40]));
    const split = playbackCalls(playback, "pcm");
    expect(split).toHaveLength(3);
    expect(Array.from(new Float32Array(split[1]?.buffer as ArrayBuffer))).toEqual([0.5]);
    expect(Array.from(new Float32Array(split[2]?.buffer as ArrayBuffer))[0]).toBeCloseTo(
      0x4001 / 32768,
      5,
    );

    env.transport.message({ type: "audio_end", seq: 3 });
    expect(playbackCalls(playback, "drain")).toHaveLength(1);

    // A finished turn lets the next one number its sentences from the start.
    env.transport.message({ type: "done" });
    env.transport.message({ type: "speaking", seq: 1, text: "A new turn." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(4);

    // Barge-in clears the queue at once and stops accepting the old sentence.
    env.callbacks.onTranscriptClear.mockClear();
    env.session.bargeIn();
    expect(env.callbacks.onTranscriptClear).toHaveBeenCalledTimes(1);
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "barge_in" });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(4);
  });

  it("forwards transcripts verbatim and leaves echo filtering to the Space", async () => {
    const env = setup();
    await open(env);
    env.transport.message({ type: "speaking", seq: 1, text: "The weather is nice today." });

    env.transport.message({ type: "partial_transcript", text: "the weather is" });
    expect(env.callbacks.onTranscript).toHaveBeenLastCalledWith({
      kind: "partial",
      text: "the weather is",
    });
    env.transport.message({ type: "final_transcript", text: "The weather is nice today" });
    expect(env.callbacks.onTranscript).toHaveBeenLastCalledWith({
      kind: "final",
      text: "The weather is nice today",
    });

    // An echo the Space recognized ends as an empty acknowledgment, with no
    // transcript forwarded and no new gate to hold.
    env.callbacks.onTranscript.mockClear();
    env.callbacks.onTranscriptClear.mockClear();
    env.transport.message({ type: "transcript_empty" });
    expect(env.callbacks.onTranscript).not.toHaveBeenCalled();
    expect(env.callbacks.onTranscriptClear).toHaveBeenCalledTimes(1);
  });

  it("reports state, waiting, and done transitions and drops waiting after it resolves", async () => {
    const env = setup();
    await open(env);

    env.transport.message({ type: "state", state: "thinking", detail: "Reading files" });
    expect(env.callbacks.onState).toHaveBeenLastCalledWith("thinking", "Reading files");
    expect(env.session.state()).toBe("thinking");

    env.transport.message({ type: "waiting", kind: "approval", summary: "Run a command" });
    expect(env.callbacks.onWaiting).toHaveBeenLastCalledWith({
      kind: "approval",
      summary: "Run a command",
    });
    expect(env.session.phase()).toBe("waiting");
    env.transport.message({ type: "state", state: "waiting" });
    expect(env.session.waiting()).toEqual({ kind: "approval", summary: "Run a command" });

    env.transport.message({ type: "state", state: "thinking" });
    expect(env.callbacks.onWaiting).toHaveBeenLastCalledWith(null);
    expect(env.session.waiting()).toBeNull();

    env.transport.message({ type: "waiting", kind: "question", summary: "Which file?" });
    env.transport.message({ type: "state", state: "waiting" });
    env.transport.message({ type: "done" });
    expect(env.callbacks.onWaiting).toHaveBeenLastCalledWith(null);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
  });

  it("holds an approval wait without starting an utterance and accepts a question answer", async () => {
    const env = setup();
    await open(env);
    env.transport.message({ type: "waiting", kind: "approval", summary: "Run a command" });
    env.transport.message({ type: "state", state: "waiting" });

    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    // Barge-in during an approval wait only stops playback; the wait stays.
    env.session.bargeIn();
    expect(env.session.waiting()).toEqual({ kind: "approval", summary: "Run a command" });

    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.waiting()).toBeNull();
    env.transport.message({ type: "waiting", kind: "question", summary: "Which file?" });
    env.transport.message({ type: "state", state: "waiting" });

    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    expect(env.transport.binaryFrames()).toHaveLength(2);
  });

  it("supports hold-to-talk press and release, including an empty press", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    env.session.setMode("hands_free");
    // Hands-free levels do not open an utterance while the mode is hold-to-talk.
    env.session.setMode("push_to_talk");
    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);

    env.session.pressStart();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "push_to_talk" });
    emitCapture(0.2, pcmFrame(3));
    expect(env.transport.binaryFrames()).toEqual([pcmFrame(3)]);
    env.session.pressEnd();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    // The closed utterance waits for its final transcript before the next one
    // may start, or a new start would cancel the in-flight transcription.
    env.transport.message({ type: "final_transcript", text: "pressed" });

    // Releasing without speaking tells the User nothing was picked up.
    const before = env.callbacks.onError.mock.calls.length;
    env.session.pressStart();
    env.session.pressEnd();
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "stop")).toHaveLength(1);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "cancel" });
    expect(env.callbacks.onError.mock.calls.length).toBe(before + 1);
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "no-speech",
      recoverable: true,
    });
    // A cancelled utterance holds no final gate: the next press starts at once.
    env.session.pressStart();
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "start")).toHaveLength(3);
    env.session.pressEnd();
  });

  it("streams native audio only while hands-free or while push-to-talk is held", async () => {
    const env = setup();
    await open(env, { engine: "native", dialog_model: "gpt-realtime" });
    emitCapture(0, pcmFrame(1));
    expect(env.transport.binaryFrames()).toEqual([pcmFrame(1)]);

    // Switching to push-to-talk stops unsolicited native PCM at once.
    env.session.setMode("push_to_talk");
    emitCapture(0, pcmFrame(2));
    expect(env.transport.binaryFrames()).toEqual([pcmFrame(1)]);

    env.session.pressStart();
    emitCapture(0, pcmFrame(3));
    expect(env.transport.binaryFrames()).toEqual([pcmFrame(1), pcmFrame(3)]);
    env.session.pressEnd();
    env.session.hangUp();
  });

  it("cancels a silent hold-to-talk release even after a long quiet hold", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");

    env.session.pressStart();
    // More quiet frames than the hands-free silence threshold; a held button
    // still owns the utterance until it is released.
    for (let frame = 0; frame < 60; frame += 1) emitCapture(0.001, pcmFrame(frame + 1));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "stop")).toBe(false);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "cancel")).toBe(false);

    env.session.pressEnd();
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "cancel")).toHaveLength(1);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "stop")).toBe(false);
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "no-speech",
      recoverable: true,
    });

    // No awaiting-final gate remains from the cancelled utterance.
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    env.session.pressEnd();
  });

  it("stops sending frames while muted and resumes after unmuting", async () => {
    const env = setup();
    await open(env);
    env.session.setMuted(true);
    expect(env.callbacks.onMute).toHaveBeenCalledWith(true);
    expect(env.callbacks.onLevel).toHaveBeenLastCalledWith({ rms: 0, peak: 0 });

    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);
    expect(env.callbacks.onLevel).toHaveBeenLastCalledWith({ rms: 0, peak: 0 });

    // Muting mid-utterance closes it cleanly.
    env.session.setMuted(false);
    emitCapture(0.2, pcmFrame(3));
    emitCapture(0.2, pcmFrame(4));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(true);
    env.session.setMuted(true);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    env.session.setMuted(true);
    expect(env.callbacks.onMute).toHaveBeenCalledTimes(3);
    expect(env.callbacks.onMute).toHaveBeenLastCalledWith(true);
  });

  it("keeps speaking and blocks hands-free until the drained player reports ended", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A long reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });

    // The Space finished sending, but the browser still has samples to render.
    expect(env.session.state()).toBe("speaking");
    expect(env.session.phase()).toBe("speaking");
    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);

    // The player rendered the last sample: now the listening state applies.
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.session.state()).toBe("listening");
    expect(env.session.phase()).toBe("listening");

    // The next hands-free utterance is accepted once playback drained.
    emitCapture(0.2, pcmFrame(3));
    emitCapture(0.2, pcmFrame(4));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
  });

  it("settles between sentences and after a second drain without sticking in speaking", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "One." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    playback.port.onmessage?.({ data: { type: "ended" } });
    // The server is still speaking the reply, so the Dock stays speaking with
    // no audio pending rather than waiting for another ended that never comes.
    expect(env.session.phase()).toBe("speaking");

    env.transport.message({ type: "speaking", seq: 2, text: "Two." });
    env.transport.binary(serverAudio(2, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 2 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.phase()).toBe("speaking");
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.session.phase()).toBe("listening");
  });

  it("treats hold-to-talk during local playback as an interruption", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Still talking." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.phase()).toBe("speaking");

    env.session.pressStart();
    const types = env.transport
      .jsonFrames()
      .map((frame) => frame.type)
      .filter((type) => type === "barge_in" || type === "start");
    expect(types).toEqual(["barge_in", "start"]);
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    env.session.hangUp();
  });

  it("does not wait for a player that does not exist yet", async () => {
    const env = setup();
    const starting = env.session.start();
    env.transport.open();
    env.transport.message(READY_FRAME);
    // Audio arrives before setupAudio creates the playback worklet: nothing is
    // playing locally, so done and state listening settle immediately.
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Too early." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.phase()).toBe("listening");
    await starting;
    await flush();
    expect(env.session.phase()).toBe("listening");
    expect(playbackCalls(worklet("neha-pcm-player"), "pcm")).toHaveLength(0);
  });

  it("settles a lost ended through the playback safety timeout", async () => {
    vi.useFakeTimers();
    const env = setup({ playbackDrainTimeoutMs: 100 });
    await open(env);
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Lost ending." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.phase()).toBe("speaking");
    await vi.advanceTimersByTimeAsync(100);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
    env.session.hangUp();
  });

  it("holds hands-free speech until the previous final transcript arrives", async () => {
    const env = setup();
    await open(env);
    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    for (let frame = 0; frame < 40; frame += 1) emitCapture(0);
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    expect(starts()).toHaveLength(1);

    emitCapture(0.2, pcmFrame(3));
    emitCapture(0.2, pcmFrame(4));
    expect(starts()).toHaveLength(1);

    env.transport.message({ type: "final_transcript", text: "hello" });
    emitCapture(0.2, pcmFrame(5));
    emitCapture(0.2, pcmFrame(6));
    expect(starts()).toHaveLength(2);
    env.session.hangUp();
  });

  it("holds the next push-to-talk utterance until the final transcript or an error", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    env.session.pressStart();
    emitCapture(0.2, pcmFrame(1));
    env.session.pressEnd();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });

    env.session.pressStart();
    expect(starts()).toHaveLength(1);

    env.transport.message({ type: "final_transcript", text: "hello" });
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    emitCapture(0.2, pcmFrame(2));
    env.session.pressEnd();
    env.session.pressStart();
    expect(starts()).toHaveLength(2);

    env.transport.message({ type: "error", code: "stt_failed", message: "Try again" });
    env.session.pressStart();
    expect(starts()).toHaveLength(3);
    env.session.hangUp();
  });

  it("releases the awaiting-final gate on an empty transcript acknowledgment", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    env.session.pressStart();
    emitCapture(0.2, pcmFrame(1));
    env.session.pressEnd();
    env.session.pressStart();
    expect(starts()).toHaveLength(1);

    env.transport.message({ type: "transcript_empty" });
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    env.session.hangUp();
  });

  it("keeps the next utterance gated through unrelated states, waits, and TTS errors", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    env.session.pressStart();
    emitCapture(0.2, pcmFrame(1));
    env.session.pressEnd();
    env.transport.message({ type: "waiting", kind: "approval", summary: "A card waits." });
    env.transport.message({ type: "state", state: "waiting" });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "error", code: "tts_failed", message: "A sentence failed." });
    env.transport.message({ type: "error", code: "run_failed", message: "Another Run failed." });
    env.session.pressStart();
    expect(starts()).toHaveLength(1);

    env.transport.message({ type: "error", code: "stt_failed", message: "The utterance failed." });
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    env.session.hangUp();
  });

  it("drops a rejected local start without opening the original final gate", async () => {
    vi.useFakeTimers();
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    env.session.pressStart();
    emitCapture(0.2, pcmFrame(1));
    env.session.pressEnd();
    await vi.advanceTimersByTimeAsync(VOICE_SESSION_FINAL_TIMEOUT_MS + 1);
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    emitCapture(0.2, pcmFrame(2));

    env.transport.message({
      type: "error",
      code: "bad_request",
      message: "the previous utterance is still being transcribed",
      start_refused: true,
    });
    env.session.pressStart();
    expect(starts()).toHaveLength(2);

    env.transport.message({ type: "final_transcript", text: "the first utterance" });
    env.session.pressStart();
    expect(starts()).toHaveLength(3);
    env.session.hangUp();
  });

  it("releases the awaiting-final gate at the exported safety timeout", async () => {
    vi.useFakeTimers();
    const env = setup({ mode: "push_to_talk" });
    await open(env, { mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");
    env.session.pressStart();
    emitCapture(0.2, pcmFrame(1));
    env.session.pressEnd();
    env.session.pressStart();
    expect(starts()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(VOICE_SESSION_FINAL_TIMEOUT_MS - 1);
    env.session.pressStart();
    expect(starts()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    env.session.hangUp();
  });

  it("ignores stale speaking and audio frames after barge-in until the server acknowledges", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Being cancelled." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    env.session.bargeIn();
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    env.transport.message({ type: "speaking", seq: 2, text: "Stale." });
    env.transport.binary(serverAudio(2, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 2 });
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);
    expect(playbackCalls(playback, "drain")).toHaveLength(0);

    // The listening ack ends the stale-frame window and a new turn plays.
    env.transport.message({ type: "state", state: "listening" });
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "New reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(2);
    env.session.hangUp();
  });

  it("stops ignoring frames when the barge-in acknowledgement times out", async () => {
    vi.useFakeTimers();
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    env.session.bargeIn();
    env.transport.message({ type: "speaking", seq: 1, text: "Stale." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(VOICE_SESSION_BARGE_ACK_TIMEOUT_MS);
    env.transport.message({ type: "speaking", seq: 1, text: "Late." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);
    env.session.hangUp();
  });
});

describe("server-VAD continuous streaming", () => {
  it("streams hands-free PCM continuously without start, stop, or a final gate", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    expect(env.callbacks.onReady).toHaveBeenCalledWith({
      stt: "gpt-4o-transcribe",
      tts: "tts-1",
      streamingStt: true,
      ttsWire: "http",
      mode: "hands_free",
      serverVad: true,
      engine: "cascade",
    });
    expect(env.session.ready()?.serverVad).toBe(true);

    for (let index = 1; index <= 4; index += 1) emitCapture(0.05, pcmFrame(index));
    expect(env.transport.binaryFrames()).toHaveLength(4);
    const types = env.transport.jsonFrames().map((frame) => frame.type);
    expect(types).not.toContain("start");
    expect(types).not.toContain("stop");
    expect(types).not.toContain("cancel");

    // No local final gate: audio keeps streaming and a hold starts at once.
    emitCapture(0.05, pcmFrame(5));
    expect(env.transport.binaryFrames()).toHaveLength(5);
    env.session.setMode("push_to_talk");
    env.session.pressStart();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "push_to_talk" });
    emitCapture(0.05, pcmFrame(6));
    env.session.pressEnd();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    env.session.hangUp();
  });

  it("runs the adaptive noise gate so quiet frames stay off the wire and speech keeps its tail", async () => {
    const env = setup();
    await open(env, { server_vad: true });

    for (let index = 0; index < 10; index += 1) emitCapture(0, pcmFrame(100 + index));
    expect(env.transport.binaryFrames()).toHaveLength(0);

    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);
    // The first quiet frame after speech is inside the hangover and still sent.
    emitCapture(0, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(2);
    for (let index = 0; index < 20; index += 1) emitCapture(0, pcmFrame(200 + index));
    const afterTail = env.transport.binaryFrames().length;
    expect(afterTail).toBeGreaterThan(2);
    expect(afterTail).toBeLessThan(22);

    // Once the hangover ends, silence is quiet again.
    emitCapture(0, pcmFrame(3));
    expect(env.transport.binaryFrames()).toHaveLength(afterTail);
    // New speech reopens the gate.
    emitCapture(0.05, pcmFrame(4));
    expect(env.transport.binaryFrames()).toHaveLength(afterTail + 1);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    env.session.hangUp();
  });

  it("stops continuous streaming while muted and resumes after unmuting", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.session.setMuted(true);
    emitCapture(0.05, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.session.setMuted(false);
    emitCapture(0.05, pcmFrame(3));
    expect(env.transport.binaryFrames()).toHaveLength(2);
    env.session.hangUp();
  });

  it("pauses continuous PCM while the Bot speaks without AEC and resumes when it leaves speaking", async () => {
    const env = setup({ RTCPeerConnection: undefined });
    await open(env, { server_vad: true });
    expect(env.session.aecActive()).toBe(false);

    env.transport.message({ type: "state", state: "speaking" });
    emitCapture(0.05, pcmFrame(1));
    emitCapture(0.05, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(0);

    env.transport.message({ type: "state", state: "thinking" });
    emitCapture(0.05, pcmFrame(3));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.transport.message({ type: "state", state: "speaking" });
    emitCapture(0.05, pcmFrame(4));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.transport.message({ type: "state", state: "listening" });
    emitCapture(0.05, pcmFrame(5));
    expect(env.transport.binaryFrames()).toHaveLength(2);
    env.session.hangUp();
  });

  it("resumes continuous PCM after the echoed reply drains", async () => {
    const env = setup({ RTCPeerConnection: undefined });
    await open(env, { server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(0);

    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    // Local audio is still draining: keep the microphone quiet for the echo.
    emitCapture(0.05, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(0);

    playback.port.onmessage?.({ data: { type: "ended" } });
    emitCapture(0.05, pcmFrame(3));
    expect(env.transport.binaryFrames()).toHaveLength(1);
    env.session.hangUp();
  });

  it("keeps streaming over the Bot's speech when the echo reference is active", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    expect(env.session.aecActive()).toBe(true);
    env.transport.message({ type: "state", state: "speaking" });
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);
    env.session.hangUp();
  });

  it("falls back to local energy VAD when the Space turns server VAD off", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.transport.message({ type: "turn_detection", server_vad: false });
    expect(env.session.ready()?.serverVad).toBe(false);
    expect(env.callbacks.onError).not.toHaveBeenCalled();

    const before = env.transport.binaryFrames().length;
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    emitCapture(0.2, pcmFrame(3));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    expect(env.transport.binaryFrames().length).toBeGreaterThan(before);
    for (let frame = 0; frame < 40; frame += 1) emitCapture(0);
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    env.session.hangUp();
  });

  it("starts continuous streaming when a mid-session frame enables server VAD", async () => {
    const env = setup();
    await open(env);
    expect(env.session.ready()?.serverVad).toBe(false);
    env.transport.message({ type: "turn_detection", server_vad: true });
    expect(env.session.ready()?.serverVad).toBe(true);
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    env.session.hangUp();
  });

  it("falls back to local VAD when stt_failed arrives while server VAD is on", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    env.transport.message({
      type: "error",
      code: "stt_failed",
      message: "The stream failed.",
    });
    expect(env.session.ready()?.serverVad).toBe(false);
    expect(env.callbacks.onError).toHaveBeenCalledWith({
      kind: "stt-failed",
      message: "The stream failed.",
      recoverable: true,
    });
    expect(env.callbacks.onClose).not.toHaveBeenCalled();

    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    env.session.hangUp();
  });

  it("keeps push-to-talk start and stop manual while server VAD is available", async () => {
    const env = setup({ mode: "push_to_talk" });
    await open(env, { server_vad: true, mode: "push_to_talk" });
    const starts = () => env.transport.jsonFrames().filter((frame) => frame.type === "start");

    emitCapture(0.05, pcmFrame(99));
    expect(env.transport.binaryFrames()).toHaveLength(0);

    env.session.pressStart();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "push_to_talk" });
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toEqual([pcmFrame(1)]);
    env.session.pressEnd();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop" });
    env.transport.message({ type: "final_transcript", text: "held" });

    env.session.pressStart();
    expect(starts()).toHaveLength(2);
    env.session.pressEnd();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "cancel" });
    env.session.hangUp();
  });

  it("switches between continuous hands-free streaming and manual push-to-talk", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.session.setMode("push_to_talk");
    expect(env.transport.jsonFrames()).toContainEqual({ type: "mode", mode: "push_to_talk" });
    emitCapture(0.05, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(1);
    env.session.pressStart();
    emitCapture(0.05, pcmFrame(3));
    env.session.pressEnd();
    env.transport.message({ type: "final_transcript", text: "hello" });

    env.session.setMode("hands_free");
    expect(env.transport.jsonFrames()).toContainEqual({ type: "mode", mode: "hands_free" });
    emitCapture(0.05, pcmFrame(4));
    expect(env.transport.binaryFrames()).toHaveLength(3);
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "start")).toHaveLength(1);
    env.session.hangUp();
  });

  it("clears buffered playback when server VAD returns the turn to listening", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A long reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // Server speech_started: no client barge_in, the Space just sends listening.
    env.transport.message({ type: "state", state: "listening" });
    expect(env.transport.jsonFrames().some((frame) => frame.type === "barge_in")).toBe(false);
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");

    // Leftover audio for the interrupted reply is dropped.
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);
    // A new reply after the interruption plays again.
    env.transport.message({ type: "speaking", seq: 1, text: "New reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(2);
    env.session.hangUp();
  });

  it("keeps rendering a normal reply tail after done before listening", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "The end." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });

    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    expect(env.session.phase()).toBe("speaking");
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
    env.session.hangUp();
  });

  it("clears draining playback when a second listening frame arrives after done + listening", async () => {
    const env = setup();
    await open(env, { engine: "native", dialog_model: "gpt-realtime", server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Fast streamed reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "done" });
    // First listening after done preserves local draining playback.
    env.transport.message({ type: "state", state: "listening" });
    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    expect(env.session.phase()).toBe("speaking");

    // User speaks while playback is still draining: Provider speech_started
    // triggers a second listening frame without done, which must stop playback.
    env.transport.message({ type: "state", state: "listening" });
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
    env.session.hangUp();
  });

  it("keeps the reply tail when the Space moves from speaking to thinking or working", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A long reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // A tool starting mid-turn moves the state without ending the reply; the
    // buffered tail keeps rendering while the player drains.
    env.transport.message({ type: "state", state: "thinking" });
    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    expect(env.session.state()).toBe("thinking");
    expect(env.session.phase()).toBe("speaking");
    env.transport.message({ type: "state", state: "working" });
    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    expect(env.session.state()).toBe("working");
    expect(env.session.phase()).toBe("speaking");

    // The following done/listening still waits for the player before listening.
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.session.phase()).toBe("listening");
    env.session.hangUp();
  });

  it("keeps the reply tail and card brief through a wait, clearing only on a later listening", async () => {
    const env = setup();
    await open(env, { server_vad: true });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A long reply." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // A wait announces a card without stopping playback; the reply tail keeps
    // rendering and the Space then speaks the card brief.
    env.transport.message({ type: "waiting", kind: "approval", summary: "Approve the write" });
    env.transport.message({ type: "state", state: "waiting" });
    expect(playbackCalls(playback, "stop")).toHaveLength(0);
    expect(env.session.phase()).toBe("waiting");
    expect(env.session.state()).toBe("waiting");

    env.transport.message({ type: "speaking", seq: 2, text: "Approve the write." });
    env.transport.binary(serverAudio(2, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(2);
    expect(playbackCalls(playback, "stop")).toHaveLength(0);

    // A server-VAD interruption to listening with no `done` drops the buffered
    // tail and brief at once.
    env.transport.message({ type: "state", state: "listening" });
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
    env.transport.binary(serverAudio(2, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(2);
    env.session.hangUp();
  });
});

describe("audio formats and MP3 playback", () => {
  function pendingDecode(): {
    promise: Promise<AudioBuffer>;
    resolve: (value: AudioBuffer) => void;
    reject: (reason?: unknown) => void;
  } {
    let resolve: (value: AudioBuffer) => void = () => undefined;
    let reject: (reason?: unknown) => void = () => undefined;
    const promise = new Promise<AudioBuffer>((done, fail) => {
      resolve = done;
      reject = fail;
    });
    return { promise, resolve, reject };
  }

  it("advertises MP3 in client_info only when the playback context can decode", async () => {
    const capable = setup();
    await open(capable);
    expect(capable.transport.jsonFrames()).toContainEqual({
      type: "client_info",
      aec_active: true,
      audio_formats: ["pcm", "mp3"],
    });
    capable.session.hangUp();

    FakeContext.decodeSupported = false;
    const pcmOnly = setup({ RTCPeerConnection: undefined });
    await open(pcmOnly);
    const info = pcmOnly.transport.jsonFrames().find((frame) => frame.type === "client_info");
    expect(info).toEqual({ type: "client_info", aec_active: false });
    expect(info !== undefined && "audio_formats" in info).toBe(false);
    pcmOnly.session.hangUp();
  });

  it("switches formats on audio_format, including while barge-in awaits acknowledgment", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    let decodeCalls = 0;
    let decodedBytes: Uint8Array | null = null;
    FakeContext.decodeHandler = async (bytes) => {
      decodeCalls += 1;
      decodedBytes = bytes;
      return fakeAudioBuffer([new Float32Array([0.75])], 24000);
    };
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "First." });
    env.transport.message({ type: "audio_format", format: "ogg" });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // While a barge-in awaits the Space's acknowledgment, binary frames are
    // still dropped, but a format announcement applies to the next reply.
    env.session.bargeIn();
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudio(1, [0x4000]));
    env.transport.message({ type: "state", state: "listening" });
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Second." });
    env.transport.binary(serverAudioBytes(1, [1, 2]));
    env.transport.message({ type: "audio_end", seq: 1 });
    await flush();
    expect(decodeCalls).toBe(1);
    expect(decodedBytes === null ? null : Array.from(decodedBytes)).toEqual([1, 2]);
    const calls = playbackCalls(playback, "pcm");
    expect(calls).toHaveLength(2);
    expect(Array.from(new Float32Array(calls[1]?.buffer as ArrayBuffer))).toEqual([0.75]);

    // Switching back to PCM during a later barge-in also applies.
    env.session.bargeIn();
    env.transport.message({ type: "audio_format", format: "pcm" });
    env.transport.message({ type: "state", state: "listening" });
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Third." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(3);
    env.session.hangUp();
  });

  it("buffers an MP3 sentence until audio_end, decodes it, and waits for playback before listening", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    let decodedBytes: Uint8Array | null = null;
    FakeContext.decodeHandler = async (bytes) => {
      decodedBytes = bytes;
      return fakeAudioBuffer([new Float32Array([0.25, -0.25])], 24000);
    };
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "MP3 sentence." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2, 3]));
    env.transport.binary(serverAudioBytes(1, [4, 5]));
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);

    env.transport.message({ type: "audio_end", seq: 1 });
    await flush();
    expect(decodedBytes === null ? null : Array.from(decodedBytes)).toEqual([1, 2, 3, 4, 5]);
    const chunks = playbackCalls(playback, "pcm");
    expect(chunks).toHaveLength(1);
    expect(Array.from(new Float32Array(chunks[0]?.buffer as ArrayBuffer))).toEqual([0.25, -0.25]);
    expect(playbackCalls(playback, "drain")).toHaveLength(1);

    // The reply end waits for the decoded audio to render.
    env.transport.message({ type: "done" });
    env.transport.message({ type: "state", state: "listening" });
    expect(env.session.phase()).toBe("speaking");
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.session.phase()).toBe("listening");
    expect(env.session.state()).toBe("listening");
    env.session.hangUp();
  });

  it("blocks hands-free capture while an MP3 sentence is buffering or decoding", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const decode = pendingDecode();
    FakeContext.decodeHandler = () => decode.promise;
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Decoding." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2]));

    // Buffering: no samples have reached the worklet yet, so hands-free must
    // not open an utterance on the room's own noise.
    emitCapture(0.2, pcmFrame(1));
    emitCapture(0.2, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    // Decoding: still nothing to play, still blocked.
    env.transport.message({ type: "audio_end", seq: 1 });
    emitCapture(0.2, pcmFrame(3));
    emitCapture(0.2, pcmFrame(4));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    expect(env.transport.binaryFrames()).toHaveLength(0);

    decode.resolve(fakeAudioBuffer([new Float32Array([0.25])], 24000));
    await flush();
    expect(playbackCalls(playback, "pcm")).toHaveLength(1);

    // Draining: hands-free waits for the player to finish the decoded sentence.
    emitCapture(0.2, pcmFrame(5));
    emitCapture(0.2, pcmFrame(6));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    playback.port.onmessage?.({ data: { type: "ended" } });

    emitCapture(0.2, pcmFrame(7));
    emitCapture(0.2, pcmFrame(8));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    env.session.hangUp();
  });

  it("mixes MP3 channels to mono and resamples to the playback context rate", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    FakeContext.decodeHandler = async () =>
      fakeAudioBuffer(
        [new Float32Array([0.5, 0.5, 0.5, 0.5]), new Float32Array([-0.25, -0.25, -0.25, -0.25])],
        48000,
      );
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Stereo." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [9]));
    env.transport.message({ type: "audio_end", seq: 1 });
    await flush();

    const chunks = playbackCalls(playback, "pcm");
    expect(chunks).toHaveLength(1);
    const samples = new Float32Array(chunks[0]?.buffer as ArrayBuffer);
    // Four mono frames at 48 kHz become two at the 24 kHz playback rate.
    expect(samples).toHaveLength(2);
    expect(Array.from(samples)).toEqual([0.125, 0.125]);
    env.session.hangUp();
  });

  it("holds a PCM sentence behind a pending MP3 sentence to keep playback order", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const decode = pendingDecode();
    FakeContext.decodeHandler = () => decode.promise;
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "MP3 first." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2]));
    env.transport.message({ type: "audio_end", seq: 1 });

    env.transport.message({ type: "speaking", seq: 2, text: "PCM second." });
    env.transport.message({ type: "audio_format", format: "pcm" });
    env.transport.binary(serverAudio(2, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 2 });
    await flush();
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);

    decode.resolve(fakeAudioBuffer([new Float32Array([0.25])], 24000));
    await flush();
    const chunks = playbackCalls(playback, "pcm");
    expect(chunks).toHaveLength(2);
    expect(Array.from(new Float32Array(chunks[0]?.buffer as ArrayBuffer))).toEqual([0.25]);
    expect(Array.from(new Float32Array(chunks[1]?.buffer as ArrayBuffer))).toEqual([0.5]);
    expect(playbackCalls(playback, "drain")).toHaveLength(2);
    env.session.hangUp();
  });

  it("barge-in clears pending MP3 buffers and drops a late decode result", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const oldDecode = pendingDecode();
    let decodeCalls = 0;
    FakeContext.decodeHandler = () => {
      decodeCalls += 1;
      return decodeCalls === 1
        ? oldDecode.promise
        : Promise.resolve(fakeAudioBuffer([new Float32Array([0.75])], 24000));
    };
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Old reply." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2]));
    env.transport.message({ type: "audio_end", seq: 1 });
    env.transport.message({ type: "speaking", seq: 2, text: "Old tail." });
    env.transport.binary(serverAudioBytes(2, [3, 4]));
    await flush();

    env.session.bargeIn();
    expect(playbackCalls(playback, "stop")).toHaveLength(1);
    oldDecode.resolve(fakeAudioBuffer([new Float32Array([1])], 24000));
    await flush();
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);
    expect(env.callbacks.onError).not.toHaveBeenCalled();

    // A fresh reply after the interruption still decodes and plays.
    env.transport.message({ type: "state", state: "listening" });
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "New reply." });
    env.transport.binary(serverAudioBytes(1, [7]));
    env.transport.message({ type: "audio_end", seq: 1 });
    await flush();
    const chunks = playbackCalls(playback, "pcm");
    expect(chunks).toHaveLength(1);
    expect(Array.from(new Float32Array(chunks[0]?.buffer as ArrayBuffer))).toEqual([0.75]);
    env.session.hangUp();
  });

  it("reports a recoverable tts-failed error when MP3 decoding fails and unblocks the next sentence", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const decode = pendingDecode();
    FakeContext.decodeHandler = () => decode.promise;
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Broken." });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2]));
    env.transport.message({ type: "audio_end", seq: 1 });

    env.transport.message({ type: "speaking", seq: 2, text: "Next." });
    env.transport.message({ type: "audio_format", format: "pcm" });
    env.transport.binary(serverAudio(2, [0x4000]));
    env.transport.message({ type: "audio_end", seq: 2 });
    await flush();
    expect(playbackCalls(playback, "pcm")).toHaveLength(0);

    decode.reject(new Error("broken mp3"));
    await flush();
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "tts-failed",
      recoverable: true,
    });
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    const chunks = playbackCalls(playback, "pcm");
    expect(chunks).toHaveLength(1);
    expect(Array.from(new Float32Array(chunks[0]?.buffer as ArrayBuffer))).toEqual([0.5]);
    env.session.hangUp();
  });

  it("advertises PCM only without decodeAudioData and handles MP3 frames safely", async () => {
    FakeContext.decodeSupported = false;
    const env = setup();
    await open(env);
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "MP3?" });
    env.transport.message({ type: "audio_format", format: "mp3" });
    env.transport.binary(serverAudioBytes(1, [1, 2]));
    env.transport.message({ type: "audio_end", seq: 1 });
    await flush();
    expect(env.callbacks.onClose).not.toHaveBeenCalled();
    expect(playbackCalls(worklet("neha-pcm-player"), "pcm")).toHaveLength(0);
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "tts-failed",
      recoverable: true,
    });
    env.session.hangUp();
  });
});

describe("voice session lifecycle and echo cancellation", () => {
  it("releases the microphone, socket, audio contexts, and loopback on hangUp", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const capture = worklet("neha-pcm-capture");
    env.transport.message({ type: "speaking", seq: 1, text: "Hello." });
    env.transport.binary(serverAudio(1, [0x4000]));

    env.session.hangUp();
    env.session.hangUp();
    expect(env.callbacks.onClose).toHaveBeenCalledTimes(1);
    expect(env.callbacks.onClose).toHaveBeenCalledWith({ reason: "hangup" });
    expect(env.session.phase()).toBe("closed");
    expect(env.transport.closed).toBe(true);
    expect(env.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(FakeContext.instances.every((context) => context.closed)).toBe(true);
    expect(playback.connections).toEqual([]);
    expect(capture.connections).toEqual([]);
    expect(playbackCalls(playback, "stop").length).toBeGreaterThanOrEqual(1);
    expect(capture.port.postMessage).toHaveBeenCalledWith({ type: "reset" });
    expect(FakePeer.instances.every((peer) => peer.closed)).toBe(true);
  });

  it("keeps a live call across page and window hiding until an explicit hang-up", async () => {
    const hidden = setup({ useSingleton: true });
    await open(hidden);
    expect(currentVoiceSession()).toBe(hidden.session);
    window.dispatchEvent(new Event("neha:window-hidden"));
    expect(hidden.callbacks.onClose).not.toHaveBeenCalled();
    expect(hidden.tracks[0]?.stop).not.toHaveBeenCalled();
    expect(currentVoiceSession()).toBe(hidden.session);

    const hiddenPage = setup({ useSingleton: true });
    await open(hiddenPage);
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
    } finally {
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
    }
    expect(hiddenPage.callbacks.onClose).not.toHaveBeenCalled();
    expect(hiddenPage.tracks[0]?.stop).not.toHaveBeenCalled();
    expect(currentVoiceSession()).toBe(hiddenPage.session);

    // The explicit hang-up is what closes the call; read-aloud takeover uses
    // the same module-level stop.
    stopVoiceSession();
    expect(hiddenPage.callbacks.onClose).toHaveBeenCalledWith({ reason: "hangup" });
    expect(hiddenPage.tracks[0]?.stop).toHaveBeenCalledTimes(1);
    expect(currentVoiceSession()).toBeNull();
    // Stopping again is quiet.
    stopVoiceSession();
    expect(hiddenPage.callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it("falls back to direct playback when loopback AEC is unavailable and holds barge-in to hold-to-talk", async () => {
    vi.stubGlobal("RTCPeerConnection", undefined);
    const env = setup({ RTCPeerConnection: undefined });
    await open(env);
    expect(env.callbacks.onAec).toHaveBeenCalledWith(false);
    expect(env.session.aecActive()).toBe(false);
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "client_info",
      aec_active: false,
      audio_formats: ["pcm", "mp3"],
    });
    const playback = worklet("neha-pcm-player");
    const playbackContext = FakeContext.instances[1];
    expect(playback.connections).toEqual([playbackContext?.destination]);
    expect(env.audio.play).not.toHaveBeenCalled();

    // Without an echo reference, a loud room during speech must not cut the
    // Bot off by itself.
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "A long reply." });
    emitCapture(0.4, pcmFrame(1));
    emitCapture(0.4, pcmFrame(2));
    expect(env.transport.jsonFrames().some((frame) => frame.type === "barge_in")).toBe(false);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);

    // Hold-to-talk remains the deliberate way to interrupt.
    env.session.setMode("push_to_talk");
    env.session.pressStart();
    const types = env.transport
      .jsonFrames()
      .map((frame) => frame.type)
      .filter((type) => type === "barge_in" || type === "start");
    expect(types).toEqual(["barge_in", "start"]);
  });

  it("uses the loopback destination when AEC connects", async () => {
    const env = setup();
    await open(env);
    const playback = worklet("neha-pcm-player");
    const playbackContext = FakeContext.instances[1];
    expect(env.session.aecActive()).toBe(true);
    expect(playback.connections).toEqual([playbackContext?.streamDestination]);
    expect(env.audio.play).toHaveBeenCalledTimes(1);
    expect(FakePeer.instances[0]?.config).toEqual({ iceServers: [] });
  });

  it("takes the audio channel when a session opens, stopping read-aloud", async () => {
    const stopReadAloud = vi.fn();
    const release = claimAudioChannel("read-aloud", stopReadAloud);
    const env = setup({ useSingleton: true });
    expect(stopReadAloud).toHaveBeenCalledTimes(1);
    await open(env);
    release();
    env.session.hangUp();
  });

  it("takes the audio channel when a session opens, stopping an inline player", async () => {
    const stopFile = vi.fn();
    const release = claimAudioChannel("file-player", stopFile);
    const env = setup({ useSingleton: true });
    expect(stopFile).toHaveBeenCalledTimes(1);
    await open(env);
    release();
    env.session.hangUp();
  });

  it("falls back when loopback negotiation fails", async () => {
    FakePeer.failOnAnswer = true;
    const env = setup();
    await open(env);
    expect(env.session.aecActive()).toBe(false);
    expect(env.callbacks.onAec).toHaveBeenCalledWith(false);
    const playback = worklet("neha-pcm-player");
    expect(playback.connections).toEqual([FakeContext.instances[1]?.destination]);
  });

  it("reports microphone permission denial as a friendly failure and releases resources", async () => {
    const env = setup();
    const starting = env.session.start();
    env.transport.open();
    env.transport.message(READY_FRAME);
    env.getUserMedia.mockRejectedValueOnce(
      Object.assign(new Error("denied"), { name: "NotAllowedError" }),
    );
    await starting;
    await flush();
    expect(env.callbacks.onError).toHaveBeenCalledWith({
      kind: "permission",
      recoverable: false,
    });
    expect(env.callbacks.onClose).toHaveBeenLastCalledWith({
      reason: "failed",
      failure: { kind: "permission", recoverable: false },
    });
    expect(env.transport.closed).toBe(true);
    expect(FakeContext.instances.every((context) => context.closed)).toBe(true);
  });
});

describe("native engine negotiation and playback clock", () => {
  it("parses native Ready with its dialog Model and waits for the client mic", async () => {
    const env = setup({ RTCPeerConnection: undefined });
    const starting = env.session.start();
    env.transport.open();
    expect(env.transport.binaryFrames()).toHaveLength(0);
    env.transport.message({
      ...READY_FRAME,
      engine: "native",
      dialog_model: "gpt-realtime",
      server_vad: false,
    });
    await starting;
    await flush();
    expect(env.callbacks.onReady).toHaveBeenCalledWith({
      stt: "gpt-4o-transcribe",
      tts: "tts-1",
      streamingStt: true,
      ttsWire: "http",
      mode: "hands_free",
      serverVad: false,
      engine: "native",
      dialogModel: "gpt-realtime",
    });
    expect(env.session.engine()).toBe("native");
    expect(env.session.ready()?.dialogModel).toBe("gpt-realtime");

    // Native is full-duplex: quiet frames and frames while the Bot speaks still
    // stream, and the client never sends utterance start/stop.
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Hello." });
    env.transport.binary(serverAudio(1, [0x4000]));
    expect(env.session.aecActive()).toBe(false);
    emitCapture(0, pcmFrame(1));
    emitCapture(0, pcmFrame(2));
    expect(env.transport.binaryFrames()).toHaveLength(2);
    expect(env.transport.jsonFrames().some((frame) => frame.type === "start")).toBe(false);
    env.session.hangUp();
  });

  it("keeps cascade behavior when Ready omits the new fields", async () => {
    const env = setup();
    await open(env);
    expect(env.callbacks.onReady).toHaveBeenCalledWith({
      stt: "gpt-4o-transcribe",
      tts: "tts-1",
      streamingStt: true,
      ttsWire: "http",
      mode: "hands_free",
      serverVad: false,
      engine: "cascade",
    });
    expect(env.session.engine()).toBe("cascade");
    env.session.hangUp();
  });

  it("sends native Playback from worklet progress, throttled and reset per stream", async () => {
    const env = setup();
    await open(env, { engine: "native", dialog_model: "gpt-realtime" });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 4, text: "A long answer." });
    env.transport.binary(serverAudio(4, [0x4000, 0x4000]));
    expect(playbackCalls(playback, "pcm")[0]).toMatchObject({ type: "pcm", seq: 4 });
    vi.useFakeTimers();

    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 2400, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 4,
      played_ms: 100,
    });
    // A rapid second report is held for the trailing throttle window.
    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 4800, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "playback")).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(100);
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 4,
      played_ms: 200,
    });

    // An ended stream sends its final progress even inside the throttle
    // window, then clears the native clock for the next sentence.
    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 6000, sample_rate: 24000 },
    });
    playback.port.onmessage?.({ data: { type: "ended" } });
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 4,
      played_ms: 250,
    });

    // The next turn may reuse the same seq; its clock starts again at zero.
    env.transport.message({ type: "speaking", seq: 4, text: "Again." });
    env.transport.binary(serverAudio(4, [0x4000]));
    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 1200, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 4,
      played_ms: 50,
    });
    env.session.hangUp();
  });

  it("flushes the trailing native playback report before a server-VAD interruption clears playback", async () => {
    const env = setup();
    await open(env, {
      engine: "native",
      dialog_model: "gpt-realtime",
      server_vad: true,
    });
    const playback = worklet("neha-pcm-player");
    vi.useFakeTimers();
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 4, text: "A long answer." });
    env.transport.binary(serverAudio(4, [0x4000]));
    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 2400, sample_rate: 24000 },
    });
    // The first report is sent at once; the next progress sits in the throttle.
    playback.port.onmessage?.({
      data: { type: "progress", seq: 4, rendered_samples: 4800, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "playback")).toHaveLength(1);

    // The server VAD says the reader started speaking: flush the queued
    // position before clearing the playback clock.
    env.transport.message({ type: "state", state: "listening" });
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 4,
      played_ms: 200,
    });
    await vi.advanceTimersByTimeAsync(150);
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "playback")).toHaveLength(2);
    env.session.hangUp();
  });

  it("sends stop_work while connected and stays quiet after hang-up", async () => {
    const env = setup();
    await open(env);
    env.session.stopWork();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "stop_work" });
    env.session.hangUp();
    env.session.stopWork();
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "stop_work")).toHaveLength(
      1,
    );
  });

  it("sends BargeInAt with the played position for native interruption and falls back to barge_in for cascade", async () => {
    const env = setup();
    await open(env, { engine: "native" });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 2, text: "Interrupt me." });
    env.transport.binary(serverAudio(2, [0x4000]));
    playback.port.onmessage?.({
      data: { type: "progress", seq: 2, rendered_samples: 1200, sample_rate: 24000 },
    });
    env.session.bargeIn();
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "barge_in_at",
      seq: 2,
      played_ms: 50,
    });
    expect(env.transport.jsonFrames().some((frame) => frame.type === "barge_in")).toBe(false);
    expect(playbackCalls(playback, "stop")).toHaveLength(1);

    // Acknowledging the barge clears the pending gate; a later interruption
    // without a new progress report uses the current sentence and 0 ms.
    env.transport.message({ type: "state", state: "listening" });
    env.transport.message({ type: "speaking", seq: 5, text: "Next." });
    env.session.bargeIn();
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "barge_in_at",
      seq: 5,
      played_ms: 0,
    });
    env.session.hangUp();

    const cascade = setup();
    await open(cascade);
    const cascadePlayback = worklet("neha-pcm-player");
    cascade.transport.message({ type: "state", state: "speaking" });
    cascade.transport.message({ type: "speaking", seq: 1, text: "Cascade." });
    cascade.transport.binary(serverAudio(1, [0x4000]));
    cascadePlayback.port.onmessage?.({
      data: { type: "progress", seq: 1, rendered_samples: 1200, sample_rate: 24000 },
    });
    expect(
      cascade.transport.jsonFrames().filter((frame) => frame.type === "playback"),
    ).toHaveLength(0);
    cascade.session.bargeIn();
    expect(cascade.transport.jsonFrames()).toContainEqual({ type: "barge_in" });
    expect(cascade.transport.jsonFrames().some((frame) => frame.type === "barge_in_at")).toBe(
      false,
    );
    cascade.session.hangUp();
  });

  it("switches native to cascade on EngineChanged, resets playback/VAD, and reports the change", async () => {
    const env = setup();
    await open(env, { engine: "native", dialog_model: "gpt-realtime" });
    const playback = worklet("neha-pcm-player");
    env.transport.message({ type: "state", state: "speaking" });
    env.transport.message({ type: "speaking", seq: 1, text: "Native." });
    env.transport.binary(serverAudio(1, [0x4000]));
    playback.port.onmessage?.({
      data: { type: "progress", seq: 1, rendered_samples: 1200, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames()).toContainEqual({
      type: "playback",
      seq: 1,
      played_ms: 50,
    });
    env.transport.message({ type: "screen_control", controlled: true, open_screen: false });
    expect(env.session.screenControlled()).toBe(true);

    env.transport.message({ type: "engine_changed", engine: "cascade", reason: "flag_off" });
    expect(env.callbacks.onEngineChanged).toHaveBeenCalledWith({
      engine: "cascade",
      reason: "flag_off",
    });
    expect(env.session.engine()).toBe("cascade");
    expect(env.session.ready()?.engine).toBe("cascade");
    expect(env.session.ready()?.serverVad).toBe(false);
    // The Screen lease survives the engine switch; only the Space's
    // authoritative ScreenControl frame clears it.
    expect(env.session.screenControlled()).toBe(true);
    expect(env.callbacks.onScreenControl).not.toHaveBeenLastCalledWith({
      controlled: false,
      openScreen: false,
    });
    expect(playbackCalls(playback, "stop").length).toBeGreaterThanOrEqual(1);

    // Late native progress is ignored after the switch.
    const playbackCount = env.transport
      .jsonFrames()
      .filter((frame) => frame.type === "playback").length;
    playback.port.onmessage?.({
      data: { type: "progress", seq: 1, rendered_samples: 24000, sample_rate: 24000 },
    });
    expect(env.transport.jsonFrames().filter((frame) => frame.type === "playback")).toHaveLength(
      playbackCount,
    );

    env.transport.message({ type: "screen_control", controlled: false, open_screen: false });
    expect(env.session.screenControlled()).toBe(false);
    expect(env.callbacks.onScreenControl).toHaveBeenLastCalledWith({
      controlled: false,
      openScreen: false,
    });

    // VAD is back on the cascade local gate: two loud frames open an utterance
    // with start instead of native's continuous streaming.
    env.transport.message({ type: "state", state: "listening" });
    emitCapture(0.05, pcmFrame(1));
    emitCapture(0.05, pcmFrame(2));
    expect(env.transport.jsonFrames()).toContainEqual({ type: "start", mode: "hands_free" });
    env.session.hangUp();
  });

  it("maps the native error codes to recoverable failure kinds without ending the session", async () => {
    const env = setup();
    await open(env, { engine: "native" });
    for (const [code, kind] of [
      ["realtime_failed", "realtime-failed"],
      ["realtime_unavailable", "realtime-unavailable"],
      ["voice_delegation_blocked", "voice-delegation-blocked"],
    ] as const) {
      env.transport.message({ type: "error", code, message: "upstream detail" });
      expect(env.callbacks.onError).toHaveBeenLastCalledWith({
        kind,
        message: "upstream detail",
        recoverable: true,
      });
      expect(env.session.phase()).not.toBe("failed");
    }
    env.session.hangUp();
  });
});

describe("Screen control during a live conversation", () => {
  it("tracks Screen control independently and releases only after the Space told it", async () => {
    const env = setup();
    await open(env, { engine: "native" });
    expect(env.session.screenControlled()).toBe(false);
    // An older Space never sends screen_control, so it never receives release.
    env.session.releaseScreenControl();
    expect(
      env.transport.jsonFrames().some((frame) => frame.type === "release_screen_control"),
    ).toBe(false);

    env.transport.message({ type: "screen_control", controlled: true, open_screen: true });
    expect(env.session.screenControlled()).toBe(true);
    expect(env.callbacks.onScreenControl).toHaveBeenLastCalledWith({
      controlled: true,
      openScreen: true,
    });
    // Control is not a wait and does not mute or pause the microphone.
    expect(env.session.waiting()).toBeNull();
    expect(env.session.muted()).toBe(false);
    expect(env.session.phase()).not.toBe("waiting");
    emitCapture(0.05, pcmFrame(1));
    expect(env.transport.binaryFrames()).toHaveLength(1);

    env.session.releaseScreenControl();
    expect(env.transport.jsonFrames()).toContainEqual({ type: "release_screen_control" });
    // The Space owns the release result; the client keeps its state until told.
    expect(env.session.screenControlled()).toBe(true);
    env.transport.message({ type: "screen_control", controlled: false, open_screen: false });
    expect(env.session.screenControlled()).toBe(false);
    expect(env.callbacks.onScreenControl).toHaveBeenLastCalledWith({
      controlled: false,
      openScreen: false,
    });
    const releases = env.transport
      .jsonFrames()
      .filter((frame) => frame.type === "release_screen_control").length;
    env.session.releaseScreenControl();
    expect(
      env.transport.jsonFrames().filter((frame) => frame.type === "release_screen_control"),
    ).toHaveLength(releases);
    env.session.hangUp();
  });

  it("keeps old Spaces without screen_control unchanged", async () => {
    const env = setup();
    await open(env);
    expect(env.session.screenControlled()).toBe(false);
    env.session.releaseScreenControl();
    expect(
      env.transport.jsonFrames().some((frame) => frame.type === "release_screen_control"),
    ).toBe(false);
    expect(env.callbacks.onScreenControl).not.toHaveBeenCalled();
    env.session.hangUp();
  });

  it("keeps Screen control through barge, releases it explicitly, and clears on close", async () => {
    const env = setup();
    await open(env, { engine: "native" });
    env.transport.message({ type: "screen_control", controlled: true, open_screen: false });
    expect(env.session.screenControlled()).toBe(true);
    env.session.bargeIn();
    expect(env.session.screenControlled()).toBe(true);
    expect(env.callbacks.onScreenControl).not.toHaveBeenLastCalledWith({
      controlled: false,
      openScreen: false,
    });
    env.session.releaseScreenControl();
    expect(env.session.screenControlled()).toBe(true);
    expect(
      env.transport.jsonFrames().some((frame) => frame.type === "release_screen_control"),
    ).toBe(true);

    env.transport.message({ type: "screen_control", controlled: false, open_screen: false });
    expect(env.session.screenControlled()).toBe(false);
    env.transport.message({ type: "screen_control", controlled: true, open_screen: false });
    expect(env.session.screenControlled()).toBe(true);
    env.session.hangUp();
    expect(env.session.screenControlled()).toBe(false);
    expect(env.callbacks.onScreenControl).toHaveBeenLastCalledWith({
      controlled: false,
      openScreen: false,
    });

    const fresh = setup();
    await open(fresh);
    expect(fresh.session.screenControlled()).toBe(false);
    fresh.session.hangUp();
  });

  it("maps screen_controlled to a calm recoverable failure without ending the call", async () => {
    const env = setup();
    await open(env, { engine: "native" });
    env.transport.message({
      type: "error",
      code: "screen_controlled",
      message: "upstream detail",
    });
    expect(env.callbacks.onError).toHaveBeenLastCalledWith({
      kind: "screen-controlled",
      message: "upstream detail",
      recoverable: true,
    });
    expect(env.session.phase()).not.toBe("failed");
    env.session.hangUp();
  });
});
