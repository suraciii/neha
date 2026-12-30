import { describe, expect, it, vi } from "vitest";
import {
  listMicrophones,
  type MicrophoneDevice,
  type MicrophoneMediaDevices,
  watchMicrophones,
} from "./microphones";

function device(kind: string, label: string, deviceId: string): MediaDeviceInfo {
  return {
    kind,
    label,
    deviceId,
    groupId: "",
    toJSON: () => ({}),
  } as unknown as MediaDeviceInfo;
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
}

function fakeMedia(devices: () => MediaDeviceInfo[]) {
  const listeners = new Set<() => void>();
  const mediaDevices: MicrophoneMediaDevices & {
    enumerateDevices: ReturnType<typeof vi.fn>;
    listeners: Set<() => void>;
  } = {
    enumerateDevices: vi.fn(async () => devices()),
    addEventListener: (type, listener) => {
      if (type === "devicechange") listeners.add(listener);
    },
    removeEventListener: (type, listener) => {
      if (type === "devicechange") listeners.delete(listener);
    },
    listeners,
  };
  return mediaDevices;
}

describe("microphone detection", () => {
  it("lists only labelled audio inputs once permission has exposed their labels", async () => {
    const hidden = fakeMedia(() => [
      device("audioinput", "", ""),
      device("audiooutput", "Speakers", "out-1"),
    ]);
    expect(await listMicrophones({ mediaDevices: hidden })).toEqual([]);

    const granted = fakeMedia(() => [
      device("audioinput", "MacBook Microphone", "mic-built-in"),
      device("audioinput", " USB Studio Mic ", "mic-usb"),
      device("audiooutput", "Speakers", "out-1"),
      device("videoinput", "Camera", "cam-1"),
    ]);
    expect(await listMicrophones({ mediaDevices: granted })).toEqual([
      { deviceId: "mic-built-in", label: "MacBook Microphone" },
      { deviceId: "mic-usb", label: "USB Studio Mic" },
    ]);
  });

  it("ignores Chromium's default and communications aliases so one physical microphone stays one choice", async () => {
    const media = fakeMedia(() => [
      device("audioinput", "Default - MacBook Microphone", "default"),
      device("audioinput", "Communications - MacBook Microphone", "communications"),
      device("audioinput", "MacBook Microphone", "mic-built-in"),
    ]);
    expect(await listMicrophones({ mediaDevices: media })).toEqual([
      { deviceId: "mic-built-in", label: "MacBook Microphone" },
    ]);
  });

  it("keeps a single input as one entry and returns nothing without mediaDevices", async () => {
    const single = fakeMedia(() => [device("audioinput", "Only Mic", "mic-1")]);
    expect(await listMicrophones({ mediaDevices: single })).toEqual([
      { deviceId: "mic-1", label: "Only Mic" },
    ]);
    expect(await listMicrophones({ mediaDevices: null })).toEqual([]);
    expect(
      await listMicrophones({
        mediaDevices: {
          enumerateDevices: async () => {
            throw new Error("denied");
          },
        },
      }),
    ).toEqual([]);
  });

  it("does not enumerate or expose inputs while the permission is denied or prompt", async () => {
    Object.defineProperty(navigator, "permissions", {
      configurable: true,
      value: {
        query: vi.fn(async () => ({ state: "denied" })),
      },
    });
    try {
      const media = fakeMedia(() => [
        device("audioinput", "MacBook Microphone", "mic-built-in"),
        device("audioinput", "USB Studio Mic", "mic-usb"),
      ]);
      expect(await listMicrophones({ mediaDevices: media })).toEqual([]);
      expect(media.enumerateDevices).not.toHaveBeenCalled();
    } finally {
      Reflect.deleteProperty(navigator, "permissions");
    }
  });

  it("reports device changes and stops after its cleanup", async () => {
    let devices = [
      device("audioinput", "MacBook Microphone", "mic-built-in"),
      device("audioinput", "USB Studio Mic", "mic-usb"),
    ];
    const media = fakeMedia(() => devices);
    const seen: MicrophoneDevice[][] = [];
    const stop = watchMicrophones((next) => seen.push(next), { mediaDevices: media });

    await settle();
    expect(seen.at(-1)?.map((entry) => entry.deviceId)).toEqual(["mic-built-in", "mic-usb"]);

    devices = [device("audioinput", "MacBook Microphone", "mic-built-in")];
    for (const listener of media.listeners) listener();
    await settle();
    expect(seen.at(-1)?.map((entry) => entry.deviceId)).toEqual(["mic-built-in"]);

    stop();
    expect(media.listeners.size).toBe(0);
  });
});
