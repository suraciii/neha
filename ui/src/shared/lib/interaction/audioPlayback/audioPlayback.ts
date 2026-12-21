import { createSignal } from "solid-js";

// One playing AudioPlayer instance, named by the element that owns the actual
// media playback rather than by a file name or a document-wide lookup. The
// token is unique per mounted player, so two audio controls with the same file
// name never stand for each other.
export interface AudioPlaybackInstance {
  token: string;
  // The Conversation whose stream holds this player. The header only pauses
  // instances of the Conversation it stands over.
  conversation: () => string;
  name: () => string;
  playing: () => boolean;
  element: () => HTMLElement | undefined;
  pause: () => void;
}

// The playback instances of one mounted single Chat. The Chat header reads the
// registry to pause audio that plays out of the stream's view; leaving the Chat
// disposes its registry, so another Conversation never answers for this one.
export interface AudioPlaybackController {
  register(instance: AudioPlaybackInstance): () => void;
  instances(): AudioPlaybackInstance[];
  // Bumped when the stream scrolls or lays out anew, so a reader that computes
  // what is off screen reads the fresh geometry.
  viewport(): number;
  notifyViewport(): void;
  pauseAll(): void;
}

let nextToken = 0;

export function createAudioPlaybackController(): AudioPlaybackController {
  const [version, setVersion] = createSignal(0);
  const [viewportVersion, setViewportVersion] = createSignal(0);
  const entries = new Map<string, AudioPlaybackInstance>();
  return {
    register(instance) {
      entries.set(instance.token, instance);
      setVersion((value) => value + 1);
      return () => {
        if (entries.get(instance.token) !== instance) return;
        entries.delete(instance.token);
        setVersion((value) => value + 1);
      };
    },
    instances() {
      version();
      return [...entries.values()];
    },
    viewport() {
      return viewportVersion();
    },
    notifyViewport() {
      setViewportVersion((value) => value + 1);
    },
    pauseAll() {
      for (const instance of entries.values()) {
        if (instance.playing()) instance.pause();
      }
    },
  };
}

// The identity one mounted AudioPlayer registers under. It belongs to the
// playback instance, not to a File id or its name.
export function audioPlaybackToken(): string {
  nextToken += 1;
  return `audio:${nextToken}`;
}
