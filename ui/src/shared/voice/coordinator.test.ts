import { afterEach, describe, expect, it, vi } from "vitest";
import { type AudioChannelKind, claimAudioChannel } from "./coordinator";

const releases: Array<() => void> = [];

function claim(kind: AudioChannelKind, stop: () => void): () => void {
  const release = claimAudioChannel(kind, stop);
  releases.push(release);
  return release;
}

afterEach(() => {
  while (releases.length > 0) releases.pop()?.();
});

describe("claimAudioChannel", () => {
  it("stops every other channel when a new one starts, never itself", () => {
    const stopReadAloud = vi.fn();
    const stopSession = vi.fn();
    const stopFile = vi.fn();

    claim("read-aloud", stopReadAloud);
    expect(stopReadAloud).not.toHaveBeenCalled();

    claim("voice-session", stopSession);
    expect(stopReadAloud).toHaveBeenCalledTimes(1);
    expect(stopSession).not.toHaveBeenCalled();

    claim("file-player", stopFile);
    expect(stopSession).toHaveBeenCalledTimes(1);
    expect(stopReadAloud).toHaveBeenCalledTimes(1);
    expect(stopFile).not.toHaveBeenCalled();
  });

  it("stops a previous owner of the same channel when another instance replaces it", () => {
    const first = vi.fn();
    const second = vi.fn();
    claim("file-player", first);
    claim("file-player", second);
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).not.toHaveBeenCalled();

    claim("read-aloud", vi.fn());
    expect(second).toHaveBeenCalledTimes(1);
    expect(first).toHaveBeenCalledTimes(1);
  });

  it("does not stop itself when a singleton reclaims with the same stop function", () => {
    const stop = vi.fn();
    claim("read-aloud", stop);
    claim("read-aloud", stop);
    expect(stop).not.toHaveBeenCalled();

    claim("file-player", vi.fn());
    expect(stop).toHaveBeenCalledTimes(1);
  });

  it("keeps a released claim from clearing a newer owner", () => {
    const stopOld = vi.fn();
    const stopNew = vi.fn();
    const releaseOld = claim("voice-session", stopOld);
    claim("voice-session", stopNew);

    releaseOld();
    claim("read-aloud", vi.fn());
    expect(stopNew).toHaveBeenCalledTimes(1);
    expect(stopOld).toHaveBeenCalledTimes(1);
  });

  it("releases idempotently and never stops a released channel later", () => {
    const stop = vi.fn();
    const release = claim("read-aloud", stop);
    release();
    release();

    claim("file-player", vi.fn());
    expect(stop).not.toHaveBeenCalled();
  });

  it("still claims the channel when another channel's stop throws", () => {
    claim("read-aloud", () => {
      throw new Error("the reader is already gone");
    });
    const stopFile = vi.fn();
    expect(() => claim("file-player", stopFile)).not.toThrow();
    expect(stopFile).not.toHaveBeenCalled();

    claim("voice-session", vi.fn());
    expect(stopFile).toHaveBeenCalledTimes(1);
  });
});
