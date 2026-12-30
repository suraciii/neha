// Microphone choice detection. Browsers hide device labels until the page has
// microphone permission, so an unlabelled input list means the selector must
// stay hidden: the module never calls getUserMedia just to populate a list.
// A single input needs no choice either, so callers offer the list only when
// more than one labelled input is present.

export interface MicrophoneDevice {
  deviceId: string;
  label: string;
}

export interface MicrophoneMediaDevices {
  enumerateDevices?: () => Promise<readonly MediaDeviceInfo[]>;
  addEventListener?: (type: "devicechange", listener: () => void) => void;
  removeEventListener?: (type: "devicechange", listener: () => void) => void;
}

export interface MicrophoneWatchOptions {
  // The browser's mediaDevices unless a test passes a stand-in.
  mediaDevices?: MicrophoneMediaDevices | null;
}

function defaultMediaDevices(): MicrophoneMediaDevices | undefined {
  if (typeof navigator === "undefined") return undefined;
  return navigator.mediaDevices as unknown as MicrophoneMediaDevices | undefined;
}

function mediaDevicesFor(options: MicrophoneWatchOptions): MicrophoneMediaDevices | undefined {
  return "mediaDevices" in options ? (options.mediaDevices ?? undefined) : defaultMediaDevices();
}

type MicrophonePermission = "granted" | "not-granted" | "unknown";

async function microphonePermission(): Promise<MicrophonePermission> {
  if (typeof navigator === "undefined") return "unknown";
  const permissions = navigator.permissions;
  if (!permissions || typeof permissions.query !== "function") return "unknown";
  try {
    const status = await permissions.query({
      name: "microphone" as PermissionName,
    });
    if (status.state === "granted") return "granted";
    if (status.state === "denied" || status.state === "prompt") return "not-granted";
    return "unknown";
  } catch {
    // Browsers without a microphone permission descriptor still expose labels
    // only after permission, so fall through to the label check.
    return "unknown";
  }
}

/**
 * The selectable microphone inputs. Labels are only populated after the
 * microphone permission is granted, so before permission (or with a denied
 * permission) the list is empty; one labelled input still returns one entry
 * and callers hide the selector unless there are at least two.
 */
export async function listMicrophones(
  options: MicrophoneWatchOptions = {},
): Promise<MicrophoneDevice[]> {
  const permission = await microphonePermission();
  if (permission === "not-granted") return [];
  const mediaDevices = mediaDevicesFor(options);
  if (!mediaDevices || typeof mediaDevices.enumerateDevices !== "function") return [];
  try {
    const devices = await mediaDevices.enumerateDevices();
    const inputs: MicrophoneDevice[] = [];
    for (const device of devices) {
      if (device.kind !== "audioinput") continue;
      const label = typeof device.label === "string" ? device.label.trim() : "";
      const deviceId = typeof device.deviceId === "string" ? device.deviceId.trim() : "";
      // No label means no permission yet; no id means the input cannot be
      // chosen by preference (the system default already covers it).
      if (label === "" || deviceId === "") continue;
      // Chromium/Electron expose two aliases for the system default beside the
      // physical input. The selector already offers "System default" first, so
      // these aliases would make a single microphone look like a choice.
      if (deviceId === "default" || deviceId === "communications") continue;
      inputs.push({ deviceId, label });
    }
    return inputs;
  } catch {
    return [];
  }
}

/**
 * Watches the selectable microphones: reads them now, again when the browser
 * reports a `devicechange`, and stops on the returned cleanup. Elements hidden
 * alone never prompt for permission.
 */
export function watchMicrophones(
  listener: (devices: MicrophoneDevice[]) => void,
  options: MicrophoneWatchOptions = {},
): () => void {
  let active = true;
  const mediaDevices = mediaDevicesFor(options);
  const refresh = () => {
    void listMicrophones(options)
      .then((devices) => {
        if (active) listener(devices);
      })
      .catch(() => {
        if (active) listener([]);
      });
  };
  mediaDevices?.addEventListener?.("devicechange", refresh);
  refresh();
  return () => {
    active = false;
    mediaDevices?.removeEventListener?.("devicechange", refresh);
  };
}
