// The small shared displays of a dictation visit: its timer and the mono
// waveform bars both composers draw from the recorder's RMS level.

export const DICTATION_WAVE_BAR_FACTORS = [0.55, 0.85, 1, 0.78, 0.5] as const;

export function formatDictationTime(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  const minutes = Math.floor(seconds / 60);
  return `${minutes}:${String(seconds % 60).padStart(2, "0")}`;
}

// RMS speech sits low in the 0..1 scale; a visual gain lets the bars move
// without changing the silence threshold.
export function dictationWaveLevel(level: number): number {
  return Math.min(1, Math.max(0, level) * 6);
}

export function dictationBarHeight(level: number, factor: number): string {
  return `${Math.round(18 + dictationWaveLevel(level) * factor * 82)}%`;
}
