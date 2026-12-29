import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  androidVoiceCallAvailable,
  listenForVoiceCallStop,
  notifyVoiceCallEnded,
  notifyVoiceCallStarted,
  VOICE_CALL_STOP_EVENT,
} from "./androidVoiceCall";

// The other half of the contract, read from the Android shell's source so the
// two constants cannot drift apart silently.
const JAVA_SIGNAL = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/android/android/app/src/main/java/ai/neha/android/VoiceCallSignal.java",
);

// The Android app tags its Space WebView with NehaAndroid/<version>.
const nehaAndroid =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1";
const androidWebView =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36";
const macChrome =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

function shell(postMessage: (message: string) => void = () => {}) {
  vi.stubGlobal("nehaVoiceCall", { postMessage });
  return postMessage;
}

function dispatchStop() {
  window.dispatchEvent(new CustomEvent(VOICE_CALL_STOP_EVENT));
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("androidVoiceCallAvailable", () => {
  it("needs the Android app's user agent and the shell's object together", () => {
    expect(androidVoiceCallAvailable(nehaAndroid)).toBe(false);
    expect(androidVoiceCallAvailable(androidWebView)).toBe(false);
    shell();
    expect(androidVoiceCallAvailable(nehaAndroid)).toBe(true);
    expect(androidVoiceCallAvailable(macChrome)).toBe(false);
  });

  it("reads the live navigator when no user agent is given", () => {
    shell();
    vi.stubGlobal("navigator", { userAgent: nehaAndroid });
    expect(androidVoiceCallAvailable()).toBe(true);
    vi.stubGlobal("navigator", { userAgent: macChrome });
    expect(androidVoiceCallAvailable()).toBe(false);
  });

  it("ignores an object without postMessage", () => {
    vi.stubGlobal("nehaVoiceCall", { postMessage: "not a function" });
    expect(androidVoiceCallAvailable(nehaAndroid)).toBe(false);
  });
});

describe("notifyVoiceCall", () => {
  it("posts the two signals the shell parses, and nothing else", () => {
    const postMessage = vi.fn();
    shell(postMessage);
    vi.stubGlobal("navigator", { userAgent: nehaAndroid });
    notifyVoiceCallStarted();
    notifyVoiceCallEnded();
    expect(postMessage.mock.calls).toEqual([['{"event":"started"}'], ['{"event":"ended"}']]);
  });

  it("posts nothing outside the Android app", () => {
    const postMessage = vi.fn();
    shell(postMessage);
    vi.stubGlobal("navigator", { userAgent: macChrome });
    notifyVoiceCallStarted();
    notifyVoiceCallEnded();
    expect(postMessage).not.toHaveBeenCalled();
  });

  it("survives a shell that refuses the signal", () => {
    const postMessage = vi.fn(() => {
      throw new Error("channel closed");
    });
    shell(postMessage);
    vi.stubGlobal("navigator", { userAgent: nehaAndroid });
    expect(() => notifyVoiceCallStarted()).not.toThrow();
    expect(() => notifyVoiceCallEnded()).not.toThrow();
    expect(postMessage).toHaveBeenCalledTimes(2);
  });
});

describe("listenForVoiceCallStop", () => {
  it("runs the stop for the shell's event until detached", () => {
    shell();
    vi.stubGlobal("navigator", { userAgent: nehaAndroid });
    const onStop = vi.fn();
    const detach = listenForVoiceCallStop(onStop);
    expect(VOICE_CALL_STOP_EVENT).toBe("neha:voice-call-stop");

    dispatchStop();
    expect(onStop).toHaveBeenCalledTimes(1);
    detach();
    dispatchStop();
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("keeps listening when the stop itself throws", () => {
    shell();
    vi.stubGlobal("navigator", { userAgent: nehaAndroid });
    const onStop = vi.fn(() => {
      throw new Error("session already gone");
    });
    listenForVoiceCallStop(onStop);
    expect(() => dispatchStop()).not.toThrow();
    dispatchStop();
    expect(onStop).toHaveBeenCalledTimes(2);
  });

  it("never listens outside the Android app", () => {
    vi.stubGlobal("navigator", { userAgent: macChrome });
    const onStop = vi.fn();
    const detach = listenForVoiceCallStop(onStop);
    dispatchStop();
    expect(onStop).not.toHaveBeenCalled();
    expect(() => detach()).not.toThrow();
  });
});

describe("the Java half of the contract", () => {
  const java = readFileSync(JAVA_SIGNAL, "utf8");

  it("pins the stop event, the object name, and the two signals to VoiceCallSignal.java", () => {
    expect(java).toContain(`STOP_EVENT = "${VOICE_CALL_STOP_EVENT}";`);
    expect(java).toContain('OBJECT_NAME = "nehaVoiceCall";');
    expect(java).toContain('name.equals("started")');
    expect(java).toContain('name.equals("ended")');
    // The hang-up script is built from that same STOP_EVENT, inside a try/catch.
    expect(java).toMatch(/new CustomEvent\(\\""\s*\+\s*STOP_EVENT\s*\+\s*"\x5C"\)\);/);
    expect(java).toMatch(/^\s*"\(function\(\)\{try\{window\.dispatchEvent/m);
    expect(java).toContain("));}catch(e){}})()");
  });
});
