import { describe, expect, it } from "vitest";
import {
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
  it("lists vermilion first among active engines and falls back safely for retired dice", () => {
    const pickerIds = AVATAR_ENGINES.map((engine) => engine.id);
    expect(pickerIds).toEqual([
      "vermilion",
      "gummy",
      "grokbot",
      "cat_ears",
      "cat_coats",
      "pixel_guild",
    ]);

    const vermilion = resolvePicture({ engine: "vermilion" }, "Neha");
    expect(vermilion.engine.id).toBe("vermilion");
    expect(vermilion.picture).toEqual({ engine: "vermilion" });

    // Unknown or retired engine objects safely fall back to the default engine.
    const retired = resolvePicture(
      { engine: "dice", colour: "violet", value: 13 } as unknown as Parameters<
        typeof resolvePicture
      >[0],
      "Ada",
    );
    expect(retired.engine.id).toBe("gummy");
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
