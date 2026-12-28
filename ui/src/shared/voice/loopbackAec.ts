// Local WebRTC loopback for the browser's echo canceller. A voice conversation
// plays the Bot's speech while the microphone stays open, so Chromium needs to
// know exactly which sound is its own output. The playback worklet feeds a
// MediaStreamAudioDestinationNode, that stream is sent to a second local
// RTCPeerConnection, and the remote track is played through an <audio> element.
// The echo canceller removes that render stream from the microphone signal.
//
// No TURN or STUN server is involved: the two peers only exchange host
// candidates on this machine. On a browser without the pieces (or when the
// loopback cannot connect in time) the voice session keeps playing straight to
// the AudioContext destination and reports `aecActive` false, leaving
// hold-to-talk as the fallback.

export const LOOPBACK_AEC_TIMEOUT_MS = 3000;

export interface LoopbackAecOptions {
  // Test seams: the browser's constructors unless a test supplies stand-ins.
  RTCPeerConnection?: typeof RTCPeerConnection;
  createAudio?: (stream: MediaStream) => HTMLAudioElement | null;
  connectionTimeoutMs?: number;
}

function peerConstructor(
  override: typeof RTCPeerConnection | undefined,
): typeof RTCPeerConnection | undefined {
  if (override !== undefined) return override;
  return typeof RTCPeerConnection === "function" ? RTCPeerConnection : undefined;
}

function defaultAudio(stream: MediaStream): HTMLAudioElement | null {
  if (typeof Audio !== "function") return null;
  try {
    const audio = new Audio();
    audio.autoplay = true;
    audio.setAttribute("playsinline", "");
    audio.srcObject = stream;
    return audio;
  } catch {
    return null;
  }
}

function isConnected(peer: RTCPeerConnection): boolean {
  const state = (peer as { connectionState?: string }).connectionState;
  const ice = (peer as { iceConnectionState?: string }).iceConnectionState;
  return state === "connected" || ice === "connected" || ice === "completed";
}

function isFailed(peer: RTCPeerConnection): boolean {
  const state = (peer as { connectionState?: string }).connectionState;
  const ice = (peer as { iceConnectionState?: string }).iceConnectionState;
  return state === "failed" || state === "closed" || ice === "failed" || ice === "closed";
}

function forwardCandidate(
  candidate: RTCIceCandidate | null,
  target: RTCPeerConnection | null,
): void {
  if (candidate === null || target === null) return;
  try {
    const adding = target.addIceCandidate(candidate) as Promise<void> | undefined;
    if (adding && typeof adding.catch === "function") adding.catch(() => undefined);
  } catch {
    // A late candidate for a closed peer is harmless.
  }
}

export class LoopbackAec {
  private readonly context: AudioContext;
  private readonly options: LoopbackAecOptions;
  private destinationNode: AudioNode;
  private active = false;
  private started = false;
  private closed = false;
  private pc1: RTCPeerConnection | null = null;
  private pc2: RTCPeerConnection | null = null;
  private streamDestination: MediaStreamAudioDestinationNode | null = null;
  private audio: HTMLAudioElement | null = null;
  private timeout: ReturnType<typeof setTimeout> | null = null;
  private abortWait: (() => void) | null = null;

  constructor(context: AudioContext, options: LoopbackAecOptions = {}) {
    this.context = context;
    this.options = options;
    this.destinationNode = context.destination;
  }

  /** Whether the loopback connected and the playback should use its stream. */
  get aecActive(): boolean {
    return this.active;
  }

  /** Where the playback worklet connects: the loopback destination when active. */
  get destination(): AudioNode {
    return this.destinationNode;
  }

  /**
   * Establishes the local loopback. Resolves false (never throws) when the
   * browser lacks the pieces, the negotiation fails, the audio element cannot
   * play, or the connection does not settle in time; the caller then keeps the
   * direct AudioContext destination.
   */
  async start(): Promise<boolean> {
    if (this.closed || this.started) return this.active;
    this.started = true;
    const Peer = peerConstructor(this.options.RTCPeerConnection);
    if (!Peer) return false;
    if (typeof this.context.createMediaStreamDestination !== "function") return false;
    if (typeof this.context.destination === "undefined") return false;

    let destination: MediaStreamAudioDestinationNode;
    try {
      destination = this.context.createMediaStreamDestination();
    } catch {
      return false;
    }
    const stream = destination.stream;
    const track = stream?.getAudioTracks?.()[0];
    if (!stream || !track) {
      this.stopStreamTracks(destination);
      return false;
    }

    let pc1: RTCPeerConnection;
    let pc2: RTCPeerConnection;
    try {
      pc1 = new Peer({ iceServers: [] });
      pc2 = new Peer({ iceServers: [] });
    } catch {
      this.stopStreamTracks(destination);
      return false;
    }
    this.pc1 = pc1;
    this.pc2 = pc2;
    this.streamDestination = destination;

    const timeoutMs = this.options.connectionTimeoutMs ?? LOOPBACK_AEC_TIMEOUT_MS;

    try {
      pc1.onicecandidate = (event) => forwardCandidate(event.candidate, pc2);
      pc2.onicecandidate = (event) => forwardCandidate(event.candidate, pc1);

      let resolvePlaying: (ok: boolean) => void = () => undefined;
      const playing = new Promise<boolean>((resolve) => {
        resolvePlaying = resolve;
      });

      pc2.ontrack = (event) => {
        if (this.closed) {
          resolvePlaying(false);
          return;
        }
        const streams = (event as RTCTrackEvent).streams;
        const remote =
          streams && streams.length > 0
            ? streams[0]
            : typeof MediaStream === "function" && event.track
              ? new MediaStream([event.track])
              : null;
        if (!remote) {
          resolvePlaying(false);
          return;
        }
        const createAudio = this.options.createAudio ?? defaultAudio;
        let audio: HTMLAudioElement | null = null;
        try {
          audio = createAudio(remote);
        } catch {
          audio = null;
        }
        if (!audio) {
          resolvePlaying(false);
          return;
        }
        this.audio = audio;
        try {
          audio.srcObject = remote;
        } catch {
          // The stream is already attached by the factory.
        }
        try {
          const played = audio.play();
          if (played && typeof played.then === "function") {
            void played.then(
              () => resolvePlaying(true),
              () => resolvePlaying(false),
            );
          } else {
            resolvePlaying(true);
          }
        } catch {
          resolvePlaying(false);
        }
      };

      try {
        pc1.addTrack(track, stream);
      } catch {
        return false;
      }

      const offer = await pc1.createOffer();
      if (this.closed) return false;
      await pc1.setLocalDescription(offer);
      if (this.closed) return false;
      await pc2.setRemoteDescription(offer);
      if (this.closed) return false;
      const answer = await pc2.createAnswer();
      if (this.closed) return false;
      await pc2.setLocalDescription(answer);
      if (this.closed) return false;
      await pc1.setRemoteDescription(answer);
      if (this.closed) return false;

      let resolveConnected: (ok: boolean) => void = () => undefined;
      const connected = new Promise<boolean>((resolve) => {
        resolveConnected = resolve;
      });
      let resolveFailed: (() => void) | null = null;
      const failed = new Promise<boolean>((resolve) => {
        resolveFailed = () => resolve(false);
      });
      let settled = false;
      const check = () => {
        if (settled) return;
        if (isFailed(pc1) || isFailed(pc2)) {
          settled = true;
          resolveConnected(false);
          resolveFailed?.();
          return;
        }
        if (isConnected(pc1) || isConnected(pc2)) {
          settled = true;
          resolveConnected(true);
        }
      };
      pc1.onconnectionstatechange = check;
      pc1.oniceconnectionstatechange = check;
      pc2.onconnectionstatechange = check;
      check();

      let timer: ReturnType<typeof setTimeout> | null = null;
      const timedOut = new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), timeoutMs);
        this.timeout = timer;
      });
      // Closing the session while negotiation is still running resolves the
      // race at once instead of leaving a pending promise behind.
      const aborted = new Promise<boolean>((resolve) => {
        this.abortWait = () => {
          resolve(false);
          resolveFailed?.();
        };
      });
      let result = false;
      try {
        result = await Promise.race([
          Promise.all([connected, playing]).then(
            ([connectedOk, playingOk]) => connectedOk && playingOk,
          ),
          failed,
          timedOut,
          aborted,
        ]);
      } finally {
        this.abortWait = null;
        if (timer !== null) clearTimeout(timer);
        this.timeout = null;
      }

      if (!result || this.closed) return false;
      this.active = true;
      this.destinationNode = destination;
      return true;
    } catch {
      return false;
    } finally {
      if (!this.active) this.cleanup();
    }
  }

  /** Releases the peers, the audio element, and the loopback stream. */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.active = false;
    this.cleanup();
  }

  private stopStreamTracks(destination: MediaStreamAudioDestinationNode): void {
    try {
      for (const track of destination.stream.getTracks()) track.stop();
    } catch {
      // A stream without tracks needs no release.
    }
  }

  private cleanup(): void {
    if (this.abortWait !== null) {
      const abort = this.abortWait;
      this.abortWait = null;
      abort();
    }
    if (this.timeout !== null) {
      clearTimeout(this.timeout);
      this.timeout = null;
    }
    this.active = false;
    this.destinationNode = this.context.destination;
    const audio = this.audio;
    this.audio = null;
    if (audio) {
      try {
        audio.pause();
      } catch {
        // A paused or released element stays quiet.
      }
      try {
        audio.srcObject = null;
      } catch {
        // Clearing an already cleared element is harmless.
      }
    }
    const destination = this.streamDestination;
    this.streamDestination = null;
    if (destination) this.stopStreamTracks(destination);
    for (const peer of [this.pc1, this.pc2]) {
      if (!peer) continue;
      try {
        peer.onicecandidate = null;
        peer.ontrack = null;
        peer.onconnectionstatechange = null;
        peer.oniceconnectionstatechange = null;
      } catch {
        // A peer without settable handlers still closes below.
      }
      try {
        peer.close();
      } catch {
        // A closed peer needs no second close.
      }
    }
    this.pc1 = null;
    this.pc2 = null;
  }
}
