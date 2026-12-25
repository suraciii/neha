import { describe, expect, it } from "vitest";
import {
  ALL_AVATAR_ENGINES,
  AVATAR_ENGINES,
  resolvePicture,
  VERMILION_CLIPS,
  VERMILION_CUES,
  vermilionCellRect,
  vermilionEngine,
  vermilionFrameIndex,
  vermilionPlaybackMode,
} from "../../index";

describe("vermilion brand die engine and motion math", () => {
  it("replaces legacy dice in the active picker while keeping legacy dice readable", () => {
    const pickerIds = AVATAR_ENGINES.map((engine) => engine.id);
    expect(pickerIds).toContain("vermilion");
    expect(pickerIds).not.toContain("dice");
    expect(ALL_AVATAR_ENGINES.map((engine) => engine.id)).toContain("dice");

    const vermilion = resolvePicture({ engine: "vermilion" }, "Neha");
    expect(vermilion.engine.id).toBe("vermilion");
    expect(vermilion.picture).toEqual({ engine: "vermilion" });

    // Persisted historical dice avatars keep rendering without losing colour or roll value.
    const legacyDice = resolvePicture({ engine: "dice", colour: "violet", value: 13 }, "Ada");
    expect(legacyDice.engine.id).toBe("dice");
    expect(legacyDice.picture).toEqual({ engine: "dice", colour: "violet", value: 13 });
  });

  it("validates only exact vermilion picture objects", () => {
    expect(vermilionEngine.isValid({ engine: "vermilion" })).toBe(true);
    expect(vermilionEngine.isValid({ engine: "gummy", material: "raspberry" })).toBe(false);
    expect(vermilionEngine.isValid(null)).toBe(false);
  });

  it("maps elapsed time to valid 40ms frames and never addresses blank tail cells", () => {
    for (const cue of VERMILION_CUES) {
      const spec = VERMILION_CLIPS[cue];
      expect(vermilionFrameIndex(cue, -50)).toBe(0);
      expect(vermilionFrameIndex(cue, 0)).toBe(0);
      expect(vermilionFrameIndex(cue, spec.ms)).toBe(spec.count - 1);
      expect(vermilionFrameIndex(cue, spec.ms + 5000)).toBe(spec.count - 1);

      // Even an out-of-range frame clamps to the last valid frame, never a blank tail cell.
      const last = vermilionCellRect(cue, spec.count + 10);
      const exactLast = vermilionCellRect(cue, spec.count - 1);
      expect(last).toEqual(exactLast);
      expect(last.sw).toBe(spec.sq);
      expect(last.sh).toBe(spec.sq);
    }
  });

  it("respects reduced motion by landing hold cues at their end pose and non-hold cues at still 01", () => {
    expect(vermilionPlaybackMode(null, false)).toEqual({ mode: "still" });
    expect(vermilionPlaybackMode("empty", false)).toEqual({ mode: "play", cue: "empty" });
    expect(vermilionPlaybackMode("empty", true)).toEqual({ mode: "still" });
    expect(vermilionPlaybackMode("work", true)).toEqual({ mode: "still" });
    expect(vermilionPlaybackMode("done", true)).toEqual({ mode: "still" });
    expect(vermilionPlaybackMode("typing", true)).toEqual({ mode: "hold-end", cue: "typing" });
    expect(vermilionPlaybackMode("ask", true)).toEqual({ mode: "hold-end", cue: "ask" });
  });
});
