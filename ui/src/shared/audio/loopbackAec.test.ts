import { afterEach, describe, expect, it, vi } from "vitest";
import { LOOPBACK_AEC_TIMEOUT_MS, LoopbackAec } from "./loopbackAec";

interface FakeTrack {
  stop: ReturnType<typeof vi.fn>;
  kind: string;
}

function fakeStream(): { stream: MediaStream; tracks: FakeTrack[] } {
  const tracks: FakeTrack[] = [{ stop: vi.fn(), kind: "audio" }];
  return {
    stream: {
      getTracks: () => tracks,
      getAudioTracks: () => tracks,
    } as unknown as MediaStream,
    tracks,
  };
}

function fakeContext(destinationStream?: MediaStream): {
  context: AudioContext;
  destination: object;
  streamDestination: { kind: string; stream: MediaStream };
  stopTracks: ReturnType<typeof vi.fn>[];
} {
  const destination = { kind: "context-destination" };
  const sourceStream = destinationStream ?? fakeStream().stream;
  const streamDestination = { kind: "stream-destination", stream: sourceStream };
  const context = {
    destination,
    sampleRate: 24000,
    createMediaStreamDestination: vi.fn(() => streamDestination),
  };
  return {
    context: context as unknown as AudioContext,
    destination,
    streamDestination,
    stopTracks: sourceStream.getTracks().map((track) => track.stop as ReturnType<typeof vi.fn>),
  };
}

class FakePeer {
  static instances: FakePeer[] = [];
  // The loopback answerer learns the connection result through these switches.
  static connectOnAnswer = true;
  static failOnAnswer = false;
  static emitTrackOnAnswer = true;

  readonly config: RTCConfiguration | undefined;
  onicecandidate: ((event: { candidate: unknown }) => void) | null = null;
  ontrack: ((event: { streams: MediaStream[]; track: unknown }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;
  oniceconnectionstatechange: (() => void) | null = null;
  connectionState = "new";
  iceConnectionState = "new";
  closed = false;
  candidates: unknown[] = [];
  tracks: Array<{ track: unknown; stream: unknown }> = [];

  constructor(config?: RTCConfiguration) {
    this.config = config;
    FakePeer.instances.push(this);
  }

  addTrack(track: unknown, stream: unknown) {
    this.tracks.push({ track, stream });
  }

  async createOffer() {
    return { type: "offer", sdp: "offer" };
  }

  async setLocalDescription() {}

  async createAnswer() {
    return { type: "answer", sdp: "answer" };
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
    if (FakePeer.emitTrackOnAnswer) {
      const sent = offerer.tracks[0];
      answerer.ontrack?.({
        streams: [sent?.stream as MediaStream],
        track: { kind: "audio" },
      });
    }
    offerer.connectionState = "connected";
    offerer.oniceconnectionstatechange?.();
    offerer.onconnectionstatechange?.();
  }

  async addIceCandidate(candidate: unknown) {
    this.candidates.push(candidate);
  }

  close() {
    this.closed = true;
    this.connectionState = "closed";
  }
}

function fakeAudio(play: () => Promise<void> = async () => {}) {
  return {
    srcObject: null as unknown,
    paused: false,
    play: vi.fn(play),
    pause: vi.fn(),
  };
}

afterEach(() => {
  FakePeer.instances = [];
  FakePeer.connectOnAnswer = true;
  FakePeer.failOnAnswer = false;
  FakePeer.emitTrackOnAnswer = true;
  vi.useRealTimers();
});

describe("LoopbackAec", () => {
  it("connects a local host-only loopback and routes playback into it", async () => {
    const { stream: destinationStream, tracks } = fakeStream();
    const { context, destination, streamDestination } = fakeContext(destinationStream);
    const audio = fakeAudio();
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
      createAudio: () => audio as unknown as HTMLAudioElement,
    });

    expect(aec.aecActive).toBe(false);
    expect(aec.destination).toBe(destination as AudioNode);

    const active = await aec.start();
    expect(active).toBe(true);
    expect(aec.aecActive).toBe(true);
    expect(aec.destination).toBe(streamDestination as unknown as AudioNode);

    // No STUN or TURN: the peers only exchange host candidates.
    expect(FakePeer.instances).toHaveLength(2);
    expect(FakePeer.instances[0]?.config).toEqual({ iceServers: [] });
    expect(FakePeer.instances[1]?.config).toEqual({ iceServers: [] });
    // The TTS stream was added to one peer and the remote track plays.
    expect(FakePeer.instances[0]?.tracks).toHaveLength(1);
    expect(audio.play).toHaveBeenCalledTimes(1);
    expect(audio.srcObject).toBe(streamDestination.stream);

    aec.close();
    expect(aec.aecActive).toBe(false);
    expect(aec.destination).toBe(destination as AudioNode);
    expect(audio.pause).toHaveBeenCalledTimes(1);
    expect(audio.srcObject).toBeNull();
    expect(FakePeer.instances.every((peer) => peer.closed)).toBe(true);
    expect(tracks.every((track) => track.stop.mock.calls.length === 1)).toBe(true);
  });

  it("falls back without a peer connection implementation", async () => {
    const { context, destination } = fakeContext();
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: undefined,
      createAudio: undefined,
    });
    // jsdom has no RTCPeerConnection; force the absent case explicitly too.
    vi.stubGlobal("RTCPeerConnection", undefined);
    try {
      expect(await aec.start()).toBe(false);
      expect(aec.aecActive).toBe(false);
      expect(aec.destination).toBe(destination as AudioNode);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("falls back when the peers fail to connect", async () => {
    FakePeer.failOnAnswer = true;
    const { context, destination } = fakeContext();
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
      createAudio: () => fakeAudio() as unknown as HTMLAudioElement,
    });
    expect(await aec.start()).toBe(false);
    expect(aec.aecActive).toBe(false);
    expect(aec.destination).toBe(destination as AudioNode);
    expect(FakePeer.instances.every((peer) => peer.closed)).toBe(true);
  });

  it("falls back when the audio element cannot play", async () => {
    const { context, destination } = fakeContext();
    const audio = fakeAudio(async () => {
      throw new Error("autoplay blocked");
    });
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
      createAudio: () => audio as unknown as HTMLAudioElement,
    });
    expect(await aec.start()).toBe(false);
    expect(aec.aecActive).toBe(false);
    expect(aec.destination).toBe(destination as AudioNode);
    expect(audio.pause).toHaveBeenCalled();
  });

  it("times out when the loopback never connects and closes cleanly", async () => {
    vi.useFakeTimers();
    FakePeer.connectOnAnswer = false;
    const { context, destination } = fakeContext();
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
      createAudio: () => fakeAudio() as unknown as HTMLAudioElement,
      connectionTimeoutMs: LOOPBACK_AEC_TIMEOUT_MS,
    });
    const started = aec.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(aec.aecActive).toBe(false);
    await vi.advanceTimersByTimeAsync(LOOPBACK_AEC_TIMEOUT_MS);
    expect(await started).toBe(false);
    expect(aec.aecActive).toBe(false);
    expect(aec.destination).toBe(destination as AudioNode);
    expect(FakePeer.instances.every((peer) => peer.closed)).toBe(true);
  });

  it("settles false at once when closed while negotiating", async () => {
    FakePeer.connectOnAnswer = false;
    const { context } = fakeContext();
    const aec = new LoopbackAec(context, {
      RTCPeerConnection: FakePeer as unknown as typeof RTCPeerConnection,
      createAudio: () => fakeAudio() as unknown as HTMLAudioElement,
      connectionTimeoutMs: 60_000,
    });
    const started = aec.start();
    await Promise.resolve();
    aec.close();
    expect(await started).toBe(false);
    expect(aec.aecActive).toBe(false);
  });
});
