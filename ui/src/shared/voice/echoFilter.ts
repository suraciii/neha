// Playback echo filtering for a live voice conversation. A microphone with no
// acoustic echo cancellation still hears the Bot's own speech; the transcript
// that comes back then reads like what the Bot just said. Comparing the heard
// text against the sentences still playing drops those echoes before the UI
// shows them. The comparison is pure text, so it runs the same in every
// browser and in tests.

// The share of the heard bigrams a broadcast sentence must cover to count as
// its echo. A paraphrase or a fresh answer stays below it.
export const PLAYBACK_ECHO_RATIO = 0.6;

// A broadcast sentence is a possible echo for this long after it was spoken,
// and only the last few sentences are kept: a much older line is unlikely to
// still be echoing through the room.
export const PLAYBACK_ECHO_WINDOW_MS = 10_000;
export const PLAYBACK_ECHO_MAX_SENTENCES = 3;

// The heard text may be a little longer than the sentence (a filler word, a
// repeated tail) and still be its echo, but a real follow-up question is much
// longer than the line it answers.
export const PLAYBACK_ECHO_LENGTH_FACTOR = 1.2;

// Letters and digits only, in every script: case, spacing, and punctuation do
// not survive a trip through speech recognition, so they do not take part in
// the comparison.
export function normalizeEchoText(text: string): string {
  return text
    .normalize("NFKC")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, "");
}

// Character bigrams are close enough to how a speaker and a recognizer
// rearrange short phrases, and cheap enough to compute on every partial.
function bigrams(text: string): string[] {
  if (text.length === 0) return [];
  if (text.length === 1) return [text];
  const grams: string[] = [];
  for (let index = 0; index < text.length - 1; index += 1) {
    grams.push(text.slice(index, index + 2));
  }
  return grams;
}

// How much of what was heard is contained in the broadcast sentence, 0..1.
// The heard text is the numerator: a short partial of a playing sentence is a
// full match, while a new sentence that happens to quote a few words is not.
export function playbackEchoRatio(played: string, heard: string): number {
  const source = normalizeEchoText(played);
  const incoming = normalizeEchoText(heard);
  if (source === "" || incoming === "") return 0;
  const known = new Set(bigrams(source));
  const heardGrams = bigrams(incoming);
  if (heardGrams.length === 0) return 0;
  let matched = 0;
  for (const gram of heardGrams) {
    if (known.has(gram)) matched += 1;
  }
  return matched / heardGrams.length;
}

// One heard string against one broadcast sentence, with both guards: enough
// shared bigrams and a length that still fits a partial repeat.
export function isPlaybackEcho(
  played: string,
  heard: string,
  ratio: number = PLAYBACK_ECHO_RATIO,
): boolean {
  const source = normalizeEchoText(played);
  const incoming = normalizeEchoText(heard);
  if (source === "" || incoming === "") return false;
  if (incoming.length > source.length * PLAYBACK_ECHO_LENGTH_FACTOR) return false;
  return playbackEchoRatio(played, heard) >= ratio;
}

interface RememberedSentence {
  text: string;
  at: number;
}

export interface PlaybackEchoGuardOptions {
  windowMs?: number;
  maxSentences?: number;
  ratio?: number;
  now?: () => number;
}

// The recent sentences the current voice session has started reading. Incoming
// partial and final transcripts are checked against them before the surface
// shows them or treats them as speech.
export class PlaybackEchoGuard {
  private readonly windowMs: number;
  private readonly maxSentences: number;
  private readonly ratio: number;
  private readonly now: () => number;
  private sentences: RememberedSentence[] = [];

  constructor(options: PlaybackEchoGuardOptions = {}) {
    this.windowMs = options.windowMs ?? PLAYBACK_ECHO_WINDOW_MS;
    this.maxSentences = options.maxSentences ?? PLAYBACK_ECHO_MAX_SENTENCES;
    this.ratio = options.ratio ?? PLAYBACK_ECHO_RATIO;
    this.now = options.now ?? (() => Date.now());
  }

  // Records a sentence the Bot is about to speak. Its own text is the echo
  // reference; an empty line carries nothing to compare.
  remember(text: string, at?: number): void {
    const trimmed = text.trim();
    if (trimmed === "") return;
    const time = at ?? this.now();
    this.sentences = this.sentences.filter(
      (sentence) => time - sentence.at <= this.windowMs && sentence.text !== trimmed,
    );
    this.sentences.push({ text: trimmed, at: time });
    if (this.sentences.length > this.maxSentences) {
      this.sentences = this.sentences.slice(-this.maxSentences);
    }
  }

  // Whether the heard text is an echo of a sentence spoken recently. Each
  // sentence is compared on its own: joining them would let two unrelated
  // lines overlap enough to swallow a new, short request.
  isEcho(heard: string, at?: number): boolean {
    const time = at ?? this.now();
    return this.sentences.some(
      (sentence) =>
        time - sentence.at <= this.windowMs && isPlaybackEcho(sentence.text, heard, this.ratio),
    );
  }

  reset(): void {
    this.sentences = [];
  }
}
