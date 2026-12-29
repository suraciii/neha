// The Android shell's write-only voice call channel.
//
// The Space page cannot call the shell. The one exception is a pair of
// write-only objects the Android app injects into the active Space's exact
// origin (`nehaExportDownload` and `nehaVoiceCall`); the page can only post to
// them. This half of the voice contract tells the shell when a live voice
// conversation opens and closes, so the shell can keep the WebView, its
// microphone, and the Space's socket alive while the app is in the background,
// and listens for the one thing the shell says back: a `neha:voice-call-stop`
// CustomEvent it dispatches when the User taps Hang up on the notification.
// The other half is `VoiceCallSignal.java` (STOP_JS); change both together.
//
// Nothing here exposes a native capability to the page, and everything is a
// no-op outside the Android app or when the shell lacks the object.
import { inNehaAndroidApp } from "./clientEnv";

declare global {
  interface Window {
    nehaVoiceCall?: { postMessage(message: string): void };
  }
}

/** The DOM event the shell dispatches to end the conversation; pinned to `STOP_EVENT` in VoiceCallSignal.java. */
export const VOICE_CALL_STOP_EVENT = "neha:voice-call-stop";

/**
 * Whether this page runs inside the Android app and the shell injected its
 * write-only voice call channel. A page without the object (a browser, an
 * older APK, the Desktop shell) never posts and never listens.
 */
export function androidVoiceCallAvailable(userAgent = navigator.userAgent): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.nehaVoiceCall?.postMessage === "function" &&
    inNehaAndroidApp(userAgent)
  );
}

/** Tells the shell a live voice conversation opened, so it may keep the app alive. */
export function notifyVoiceCallStarted(): void {
  post("started");
}

/** Tells the shell the conversation closed; every end path ends here. */
export function notifyVoiceCallEnded(): void {
  post("ended");
}

/**
 * Runs {@link onStop} whenever the shell ends the conversation from its
 * notification. Returns the function that stops listening.
 */
export function listenForVoiceCallStop(onStop: () => void): () => void {
  if (!androidVoiceCallAvailable()) return () => {};
  const handler = () => {
    try {
      onStop();
    } catch {
      // The conversation's own failure handling owns what happens next.
    }
  };
  window.addEventListener(VOICE_CALL_STOP_EVENT, handler);
  return () => window.removeEventListener(VOICE_CALL_STOP_EVENT, handler);
}

function post(event: "started" | "ended"): void {
  if (!androidVoiceCallAvailable()) return;
  try {
    window.nehaVoiceCall?.postMessage(JSON.stringify({ event }));
  } catch {
    // A shell that refuses the signal leaves the conversation untouched.
  }
}
