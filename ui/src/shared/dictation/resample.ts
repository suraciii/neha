// Linear PCM resampling for the speech paths. The Space always sends 24 kHz
// mono PCM, while a browser's AudioContext may run at 44.1 kHz or 48 kHz; a
// browser that refuses the requested rate gets a linear resample so speech
// keeps its tempo instead of playing too fast. The function is pure so both
// players and their tests share one implementation.

// An input with nothing to resample, or a rate that cannot describe a
// duration, comes back untouched: callers can hand it to the worklet safely.
function usableRate(rate: number): boolean {
  return Number.isFinite(rate) && rate > 0;
}

/**
 * Resamples `samples` from `fromRate` to `toRate` with linear interpolation.
 * The same rate returns the input untouched, and an empty input or an invalid
 * rate never throws.
 */
export function resampleLinear(
  samples: Float32Array,
  fromRate: number,
  toRate: number,
): Float32Array {
  if (samples.length === 0) return samples;
  if (!usableRate(fromRate) || !usableRate(toRate)) return samples;
  if (fromRate === toRate) return samples;
  const ratio = fromRate / toRate;
  const length = Math.max(1, Math.round(samples.length / ratio));
  const out = new Float32Array(length);
  for (let index = 0; index < length; index += 1) {
    const position = index * ratio;
    const lower = Math.min(Math.floor(position), samples.length - 1);
    const upper = Math.min(lower + 1, samples.length - 1);
    const fraction = position - Math.floor(position);
    const first = samples[lower] ?? 0;
    const second = samples[upper] ?? first;
    out[index] = first + (second - first) * fraction;
  }
  return out;
}
