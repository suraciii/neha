// One audio channel at a time across the page: read-aloud, a live voice
// conversation, and an inline audio file player never share the speakers or
// the microphone. Each surface claims its channel when it starts; claiming
// stops every other channel first. The registry is deliberately tiny and
// non-reactive, so tests can drive it without a browser.

export type AudioChannelKind = "read-aloud" | "voice-session" | "file-player" | "dictation";

interface Registration {
  readonly kind: AudioChannelKind;
  readonly stop: () => void;
}

const channels = new Map<AudioChannelKind, Registration>();

function stopQuietly(stop: () => void): void {
  try {
    stop();
  } catch {
    // A channel that cannot stop must not keep the next one silent.
  }
}

/**
 * Claims `kind` for the caller and stops every other active channel. A
 * previous registration of the same kind is stopped too when it belongs to a
 * different owner (another inline player, for instance), but not when the same
 * singleton stop function claims again: read-aloud and a voice conversation
 * must not stop themselves as they start. Returns an idempotent release that
 * only clears this exact claim, so a late release never drops a newer owner.
 */
export function claimAudioChannel(kind: AudioChannelKind, stop: () => void): () => void {
  const token: Registration = { kind, stop };
  const previous = channels.get(kind);
  const others: Registration[] = [];
  for (const [otherKind, registration] of channels) {
    if (otherKind !== kind) others.push(registration);
  }
  // Register before stopping the others: a stop callback that re-enters the
  // coordinator therefore sees the new owner and cannot stop it.
  channels.set(kind, token);
  if (previous !== undefined && previous.stop !== stop) stopQuietly(previous.stop);
  for (const registration of others) {
    if (channels.get(registration.kind) === registration) channels.delete(registration.kind);
    stopQuietly(registration.stop);
  }
  return () => {
    if (channels.get(kind) === token) channels.delete(kind);
  };
}
