import { afterEach, describe, expect, it } from "vitest";
import {
  dictationPolishEnabled,
  dictationVoiceChoice,
  setDictationPolishEnabled,
  setDictationVoiceChoice,
} from "./preferences";

afterEach(() => localStorage.clear());

describe("dictation preferences", () => {
  it("keeps polishing on by default and only an explicit false turns it off", () => {
    expect(dictationPolishEnabled()).toBe(true);
    setDictationPolishEnabled(false);
    expect(localStorage.getItem("neha.voice.dictation.polish")).toBe("false");
    expect(dictationPolishEnabled()).toBe(false);
    setDictationPolishEnabled(true);
    expect(dictationPolishEnabled()).toBe(true);
  });

  it("stores and clears one Model choice, ignoring unreadable values", () => {
    expect(dictationVoiceChoice()).toBeNull();
    setDictationVoiceChoice({ providerId: "p1", modelId: "m1" });
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBe(
      JSON.stringify({ providerId: "p1", modelId: "m1" }),
    );
    expect(dictationVoiceChoice()).toEqual({ providerId: "p1", modelId: "m1" });
    setDictationVoiceChoice(null);
    expect(dictationVoiceChoice()).toBeNull();

    localStorage.setItem("neha.voice.dictation.stt", "{not json");
    expect(dictationVoiceChoice()).toBeNull();
    localStorage.setItem("neha.voice.dictation.stt", JSON.stringify({ providerId: "" }));
    expect(dictationVoiceChoice()).toBeNull();
  });
});
