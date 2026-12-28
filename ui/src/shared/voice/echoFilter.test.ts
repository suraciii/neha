import { describe, expect, it } from "vitest";
import {
  isPlaybackEcho,
  normalizeEchoText,
  PLAYBACK_ECHO_RATIO,
  PlaybackEchoGuard,
  playbackEchoRatio,
} from "./echoFilter";

describe("playback echo text comparison", () => {
  it("normalizes case, spacing, punctuation, and full-width forms", () => {
    expect(normalizeEchoText("  Hello, World!  ")).toBe("helloworld");
    expect(normalizeEchoText("你好，世界！")).toBe("你好世界");
    expect(normalizeEchoText("ＡＢＣ 123")).toBe("abc123");
    expect(normalizeEchoText("   ")).toBe("");
  });

  it("treats an identical English or Chinese sentence as an echo", () => {
    expect(playbackEchoRatio("The weather is nice today.", "the weather is nice today")).toBe(1);
    expect(isPlaybackEcho("The weather is nice today.", "the weather is nice today")).toBe(true);
    expect(isPlaybackEcho("今天天气很好。", "今天天气很好")).toBe(true);
    expect(isPlaybackEcho("今天天气很好。", "今天天气很好。")).toBe(true);
  });

  it("treats a partial repeat of a playing sentence as an echo", () => {
    // A recognizer cuts the tail off while the Bot is still speaking.
    expect(playbackEchoRatio("The weather is nice today.", "the weather is")).toBe(1);
    expect(isPlaybackEcho("The weather is nice today.", "the weather is")).toBe(true);
    expect(isPlaybackEcho("今天天气很好。", "今天天气")).toBe(true);
    expect(isPlaybackEcho("Could you open the notes for me", "open the notes")).toBe(true);
  });

  it("keeps a different sentence even when it shares a few words", () => {
    expect(isPlaybackEcho("The weather is nice today.", "please open the notes")).toBe(false);
    expect(isPlaybackEcho("今天天气很好。", "帮我打开笔记")).toBe(false);
    expect(playbackEchoRatio("The weather is nice today.", "open the notes")).toBeLessThan(
      PLAYBACK_ECHO_RATIO,
    );
  });

  it("keeps a much longer answer that contains the played words", () => {
    const played = "The weather is nice today.";
    const heard =
      "The weather is nice today but could you also check tomorrow morning before I leave for the airport";
    expect(isPlaybackEcho(played, heard)).toBe(false);
    // The length guard alone keeps a fresh follow-up from being dropped.
    expect(heard.length).toBeGreaterThan(played.length * 1.2);
  });

  it("never treats empty text as an echo", () => {
    expect(playbackEchoRatio("", "hello")).toBe(0);
    expect(playbackEchoRatio("hello", "")).toBe(0);
    expect(playbackEchoRatio("   ", "!!!")).toBe(0);
    expect(isPlaybackEcho("hello", "")).toBe(false);
    expect(isPlaybackEcho("", "hello")).toBe(false);
  });
});

describe("PlaybackEchoGuard", () => {
  it("remembers broadcast sentences and matches their echoes", () => {
    const guard = new PlaybackEchoGuard({ now: () => 1000 });
    guard.remember("Let me check the calendar.");
    expect(guard.isEcho("let me check the calendar")).toBe(true);
    expect(guard.isEcho("please turn off the lights")).toBe(false);
  });

  it("keeps only the recent window and the last few sentences", () => {
    let now = 0;
    const guard = new PlaybackEchoGuard({ now: () => now });
    guard.remember("Alpha beta gamma.");
    now = 4000;
    guard.remember("Delta epsilon zeta.");
    now = 9000;
    guard.remember("Eta theta iota.");
    expect(guard.isEcho("alpha beta gamma", 9000)).toBe(true);
    now = 10_500;
    guard.remember("Kappa lambda mu.");
    // Four sentences: the oldest has fallen out of the three-sentence memory.
    expect(guard.isEcho("alpha beta gamma", 10_500)).toBe(false);
    expect(guard.isEcho("kappa lambda mu", 10_500)).toBe(true);
    // Ten seconds after the second sentence it is no longer echoed.
    expect(guard.isEcho("delta epsilon zeta", 20_000)).toBe(false);
  });

  it("forgets everything on reset", () => {
    const guard = new PlaybackEchoGuard({ now: () => 0 });
    guard.remember("Hello there.");
    guard.reset();
    expect(guard.isEcho("hello there")).toBe(false);
  });
});
