import { describe, expect, it } from "vitest";
import { resampleLinear } from "./resample";

function ramp(count: number): Float32Array {
  const samples = new Float32Array(count);
  for (let index = 0; index < count; index += 1) samples[index] = index;
  return samples;
}

describe("resampleLinear", () => {
  it("returns the same samples untouched at the same rate", () => {
    const samples = ramp(64);
    expect(resampleLinear(samples, 24000, 24000)).toBe(samples);
    const empty = new Float32Array(0);
    expect(resampleLinear(empty, 24000, 44100)).toBe(empty);
  });

  it("keeps one second of 24 kHz speech one second at 44.1 kHz", () => {
    const input = new Float32Array(24000);
    const output = resampleLinear(input, 24000, 44100);
    expect(output).toHaveLength(44100);
    expect(output.length / 44100).toBeCloseTo(1, 10);
  });

  it("keeps one second of 24 kHz speech one second at 48 kHz", () => {
    const input = new Float32Array(24000);
    const output = resampleLinear(input, 24000, 48000);
    expect(output).toHaveLength(48000);
    expect(output.length / 48000).toBeCloseTo(24000 / 24000, 10);
  });

  it("keeps the duration within one output sample for other content lengths", () => {
    const samples = ramp(1000);
    const output = resampleLinear(samples, 24000, 44100);
    expect(Math.abs(output.length - (samples.length * 44100) / 24000)).toBeLessThanOrEqual(0.5);
    expect(Math.abs(output.length / 44100 - samples.length / 24000)).toBeLessThanOrEqual(1 / 44100);
  });

  it("interpolates linearly between neighbouring samples", () => {
    const output = resampleLinear(new Float32Array([0, 0.5, 1]), 2, 4);
    expect(Array.from(output)).toEqual([0, 0.25, 0.5, 0.75, 1, 1]);
  });

  it("is safe with an empty input or a rate that cannot describe a duration", () => {
    const samples = ramp(16);
    expect(resampleLinear(samples, 0, 24000)).toBe(samples);
    expect(resampleLinear(samples, -24000, 24000)).toBe(samples);
    expect(resampleLinear(samples, 24000, 0)).toBe(samples);
    expect(resampleLinear(samples, Number.NaN, 24000)).toBe(samples);
    expect(resampleLinear(samples, 24000, Number.POSITIVE_INFINITY)).toBe(samples);
  });
});
