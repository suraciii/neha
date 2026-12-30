// The page-wide voice-call registry: one live voice conversation at a time,
// like the single read-aloud player. The Chat opens one, and surfaces that
// must yield (read-aloud) call the module-level stop; hiding the window keeps
// the call. The reactive summary lets surfaces outside the Chat (the desktop
// companion snapshot) observe the call without polling.

import { createSignal, untrack } from "solid-js";
import { claimAudioChannel } from "../coordinator";
import type {
  VoiceSession,
  VoiceSessionClose,
  VoiceSessionOptions,
  VoiceSessionPhase,
} from "../voiceSession";

export interface VoiceCallSummary {
  active: boolean;
  phase: VoiceSessionPhase;
  muted: boolean;
  chatId: string | null;
}

const idleVoiceCall: VoiceCallSummary = {
  active: false,
  phase: "idle",
  muted: false,
  chatId: null,
};

export interface VoiceCallRegistry {
  /**
   * A small reactive summary of the live voice conversation for surfaces
   * outside the Chat (the desktop companion snapshot). It updates on open,
   * close, phase, and mute changes without polling, and stays idle when no
   * conversation exists.
   */
  voiceCallSummary(): VoiceCallSummary;
  currentVoiceSession(): VoiceSession | null;
  openVoiceSession(options: VoiceSessionOptions): VoiceSession;
  clearVoiceCallFailure(): void;
  stopVoiceSession(): void;
}

export function createVoiceCallRegistry(
  createSession: (options: VoiceSessionOptions) => VoiceSession,
): VoiceCallRegistry {
  let currentSession: VoiceSession | null = null;
  const [voiceCall, setVoiceCall] = createSignal<VoiceCallSummary>(idleVoiceCall);

  function voiceCallSummary(): VoiceCallSummary {
    return voiceCall();
  }

  function publishVoiceCall(session: VoiceSession | null): void {
    if (session === null) {
      setVoiceCall(idleVoiceCall);
      return;
    }
    setVoiceCall({
      active: true,
      phase: session.phase(),
      muted: session.muted(),
      chatId: session.chatId,
    });
  }

  /// Keeps one terminal failure visible to surfaces outside the Chat, so the
  /// Companion Bar can tell the user why a hidden-window call did not start.
  /// A normal hang-up returns to the idle summary.
  function publishClosedVoiceCall(close: VoiceSessionClose): void {
    if (close.reason === "failed" || close.failure !== undefined) {
      setVoiceCall({
        active: false,
        phase: "failed",
        muted: false,
        chatId: null,
      });
    } else {
      setVoiceCall(idleVoiceCall);
    }
  }

  function currentVoiceSession(): VoiceSession | null {
    return currentSession;
  }

  function openVoiceSession(options: VoiceSessionOptions): VoiceSession {
    // A live conversation owns the speakers and the microphone: claiming the
    // voice-session channel stops read-aloud and any inline audio file. The
    // previous session, if any, is hung up below like before.
    const releaseChannel = claimAudioChannel("voice-session", stopVoiceSession);
    stopVoiceSession();
    const callbacks = options.callbacks;
    let session: VoiceSession;
    const publish = () => {
      if (currentSession === session) publishVoiceCall(session);
    };
    session = createSession({
      ...options,
      callbacks: {
        ...callbacks,
        onPhase: (phase) => {
          // Publish before user callbacks so a throwing consumer cannot leave
          // the reactive call summary stale.
          publish();
          callbacks?.onPhase?.(phase);
        },
        onMute: (muted) => {
          publish();
          callbacks?.onMute?.(muted);
        },
        onClose: (close) => {
          if (currentSession === session) currentSession = null;
          // The release is token-scoped, so a session closed after a newer one
          // claimed the channel leaves the newer claim alone.
          releaseChannel();
          if (currentSession === null) {
            publishClosedVoiceCall(close);
          } else {
            publishVoiceCall(currentSession);
          }
          callbacks?.onClose?.(close);
        },
      },
    });
    currentSession = session;
    publishVoiceCall(session);
    return session;
  }

  function clearVoiceCallFailure(): void {
    if (currentSession === null && untrack(voiceCall).phase === "failed") {
      setVoiceCall(idleVoiceCall);
    }
  }

  function stopVoiceSession(): void {
    const session = currentSession;
    if (session === null) {
      clearVoiceCallFailure();
      return;
    }
    currentSession = null;
    publishVoiceCall(null);
    session.hangUp();
  }

  return {
    voiceCallSummary,
    currentVoiceSession,
    openVoiceSession,
    clearVoiceCallFailure,
    stopVoiceSession,
  };
}
