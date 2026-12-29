import { afterEach, describe, expect, it } from "vitest";
import {
  botVoiceChoice,
  dictationPolishEnabled,
  dictationVoiceChoice,
  SPEECH_VOICES,
  setBotVoiceChoice,
  setDictationPolishEnabled,
  setDictationVoiceChoice,
  setSpeechVoiceChoice,
  setVoiceMicDeviceId,
  setVoiceSessionMode,
  speechVoiceChoice,
  voiceMicDeviceId,
  voiceSessionMode,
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

describe("read-aloud preferences", () => {
  it("stores and clears the speech synthesis Model override on its own key", () => {
    expect(speechVoiceChoice()).toBeNull();
    setSpeechVoiceChoice({ providerId: "p2", modelId: "tts-1" });
    expect(localStorage.getItem("neha.voice.speech.tts")).toBe(
      JSON.stringify({ providerId: "p2", modelId: "tts-1" }),
    );
    expect(speechVoiceChoice()).toEqual({ providerId: "p2", modelId: "tts-1" });
    // The dictation choice is a separate device preference.
    expect(dictationVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBeNull();
    setSpeechVoiceChoice(null);
    expect(speechVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.speech.tts")).toBeNull();

    localStorage.setItem("neha.voice.speech.tts", "{not json");
    expect(speechVoiceChoice()).toBeNull();
    localStorage.setItem("neha.voice.speech.tts", JSON.stringify({ providerId: "p2" }));
    expect(speechVoiceChoice()).toBeNull();
  });

  it("offers the OpenAI voice names in the dropdown order", () => {
    expect(SPEECH_VOICES).toEqual([
      "alloy",
      "ash",
      "ballad",
      "coral",
      "echo",
      "fable",
      "onyx",
      "nova",
      "sage",
      "shimmer",
      "verse",
    ]);
  });

  it("keeps one reading voice per Bot and drops the default cleanly", () => {
    expect(botVoiceChoice("b1")).toBeNull();
    setBotVoiceChoice("b1", "nova");
    expect(localStorage.getItem("neha.voice.speech.botVoice")).toBe(JSON.stringify({ b1: "nova" }));
    expect(botVoiceChoice("b1")).toBe("nova");
    expect(botVoiceChoice("b2")).toBeNull();

    setBotVoiceChoice("b2", " alloy ");
    expect(JSON.parse(localStorage.getItem("neha.voice.speech.botVoice") ?? "{}")).toEqual({
      b1: "nova",
      b2: "alloy",
    });
    expect(botVoiceChoice("b2")).toBe("alloy");

    // A blank voice means the default and only removes that Bot's entry.
    setBotVoiceChoice("b1", null);
    expect(botVoiceChoice("b1")).toBeNull();
    expect(botVoiceChoice("b2")).toBe("alloy");
    setBotVoiceChoice("b2", "   ");
    expect(botVoiceChoice("b2")).toBeNull();
    expect(localStorage.getItem("neha.voice.speech.botVoice")).toBeNull();
  });

  it("ignores a corrupt Bot voice map and drops invalid entries one by one", () => {
    localStorage.setItem("neha.voice.speech.botVoice", "{not json");
    expect(botVoiceChoice("b1")).toBeNull();
    // A write after corrupt data starts a clean map instead of failing.
    setBotVoiceChoice("b1", "echo");
    expect(botVoiceChoice("b1")).toBe("echo");

    localStorage.setItem(
      "neha.voice.speech.botVoice",
      JSON.stringify({ b1: "echo", b2: 7, b3: "", b4: "  ", b5: "sage" }),
    );
    expect(botVoiceChoice("b1")).toBe("echo");
    expect(botVoiceChoice("b2")).toBeNull();
    expect(botVoiceChoice("b3")).toBeNull();
    expect(botVoiceChoice("b4")).toBeNull();
    expect(botVoiceChoice("b5")).toBe("sage");

    localStorage.setItem("neha.voice.speech.botVoice", JSON.stringify(["nova"]));
    expect(botVoiceChoice("b1")).toBeNull();
    expect(botVoiceChoice("")).toBeNull();
    setBotVoiceChoice("", "nova");
    expect(localStorage.getItem("neha.voice.speech.botVoice")).toBe(JSON.stringify(["nova"]));
  });
});

describe("microphone preference", () => {
  it("stores one chosen deviceId under neha.voice.mic and clears on default", () => {
    expect(voiceMicDeviceId()).toBeNull();
    setVoiceMicDeviceId(" usb-mic ");
    expect(localStorage.getItem("neha.voice.mic")).toBe("usb-mic");
    expect(voiceMicDeviceId()).toBe("usb-mic");
    setVoiceMicDeviceId(null);
    expect(voiceMicDeviceId()).toBeNull();
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();

    localStorage.setItem("neha.voice.mic", "   ");
    expect(voiceMicDeviceId()).toBeNull();
    setVoiceMicDeviceId("");
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
  });
});

describe("voice conversation preferences", () => {
  it("defaults to hands-free, remembers hold-to-talk, and falls back on bad values", () => {
    expect(voiceSessionMode()).toBe("hands_free");
    setVoiceSessionMode("push_to_talk");
    expect(localStorage.getItem("neha.voice.session.mode")).toBe("push_to_talk");
    expect(voiceSessionMode()).toBe("push_to_talk");
    setVoiceSessionMode("hands_free");
    expect(voiceSessionMode()).toBe("hands_free");

    localStorage.setItem("neha.voice.session.mode", "something-else");
    expect(voiceSessionMode()).toBe("hands_free");
    expect(localStorage.getItem("neha.voice.session.mode")).toBe("something-else");
  });
});
