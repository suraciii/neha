import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { Message } from "@/shared/api";
import { setTimeZonePreference } from "@/shared/lib/format";
import {
  canGroupContinue,
  GROUP_CONTINUATION_MAX_CODE_POINTS,
  groupDisplayText,
  isGroupPlainShortText,
} from "./groupContinuation";

function message(
  id: string,
  text: string,
  at = "2026-01-01T09:00:00.000Z",
  author: "bot" | "user" = "bot",
  idOfAuthor = author === "bot" ? "b1" : "u1",
): Message {
  return {
    id,
    chat: "g1",
    author: { kind: author, id: idOfAuthor },
    acting: "u1",
    text,
    at,
    seq: id,
    run: null,
    file: null,
  };
}

const base = { beforeBoundary: false, currentBoundary: false };

describe("Group continuation criteria", () => {
  it("continues the same author inside the same day and five-minute window", () => {
    const before = message("a", "封面选好了。", "2026-01-01T09:00:00.000Z");
    const sameSecond = message("b", "就用右边这张。", "2026-01-01T09:00:00.000Z");
    const beforeLimit = message("c", "左上角留白。", "2026-01-01T09:04:59.999Z");
    const atLimit = message("d", "书名晚点放。", "2026-01-01T09:05:00.000Z");
    expect(canGroupContinue(before, sameSecond, { ...base, tz: "UTC" })).toBe(true);
    expect(canGroupContinue(before, beforeLimit, { ...base, tz: "UTC" })).toBe(true);
    expect(canGroupContinue(before, atLimit, { ...base, tz: "UTC" })).toBe(false);
  });

  it("requires the same author kind and id", () => {
    const bot = message("a", "好。", "2026-01-01T09:00:00.000Z", "bot", "b1");
    const otherBot = message("b", "好。", "2026-01-01T09:00:10.000Z", "bot", "b2");
    const user = message("c", "好。", "2026-01-01T09:00:10.000Z", "user", "u1");
    expect(canGroupContinue(bot, otherBot, { ...base, tz: "UTC" })).toBe(false);
    expect(canGroupContinue(bot, user, { ...base, tz: "UTC" })).toBe(false);
    expect(
      canGroupContinue(
        message("d", "好。", "2026-01-01T09:00:00.000Z", "user", "u1"),
        message("e", "嗯。", "2026-01-01T09:00:10.000Z", "user", "u1"),
        { ...base, tz: "UTC" },
      ),
    ).toBe(true);
  });

  it("reopens across a day boundary and rejects a negative or invalid gap", () => {
    const before = message("a", "晚安。", "2026-01-01T23:59:50.000Z");
    const after = message("b", "早。", "2026-01-02T00:00:05.000Z");
    expect(canGroupContinue(before, after, { ...base, tz: "UTC" })).toBe(false);
    expect(canGroupContinue(after, before, { ...base, tz: "UTC" })).toBe(false);
    expect(
      canGroupContinue(
        message("c", "好。", "not-a-date"),
        message("d", "好。", "2026-01-01T09:00:00.000Z"),
        { ...base, tz: "UTC" },
      ),
    ).toBe(false);
    // A day boundary follows the display zone, not the host zone.
    const west = message("e", "晚安。", "2026-01-01T15:59:50.000Z");
    const east = message("f", "早。", "2026-01-01T16:00:05.000Z");
    expect(canGroupContinue(west, east, { ...base, tz: "UTC" })).toBe(true);
    expect(canGroupContinue(west, east, { ...base, tz: "Asia/Shanghai" })).toBe(false);
  });

  it("counts Unicode code points up to 120 and rejects longer text", () => {
    const atLimit = "好".repeat(GROUP_CONTINUATION_MAX_CODE_POINTS);
    const overLimit = `${atLimit}好`;
    expect([...atLimit]).toHaveLength(120);
    expect(isGroupPlainShortText(message("a", atLimit))).toBe(true);
    expect(isGroupPlainShortText(message("b", overLimit))).toBe(false);
    // Emoji count as one code point, not two UTF-16 units.
    const emoji = "😀".repeat(GROUP_CONTINUATION_MAX_CODE_POINTS);
    expect(isGroupPlainShortText(message("c", emoji))).toBe(true);
    expect(isGroupPlainShortText(message("d", `${emoji}😀`))).toBe(false);
    expect(
      canGroupContinue(message("e", "好。"), message("f", "好。", "2026-01-01T09:00:10.000Z"), {
        ...base,
        tz: "UTC",
      }),
    ).toBe(true);
    expect(
      canGroupContinue(message("g", overLimit), message("h", "好。", "2026-01-01T09:00:10.000Z"), {
        ...base,
        tz: "UTC",
      }),
    ).toBe(false);
  });

  it("allows inline Markdown but rejects block Markdown, newlines, and blank text", () => {
    const bot = (text: string) => message("a", text);
    expect(isGroupPlainShortText(bot("**加粗**和 `code` 还有 [链接](https://example.com)"))).toBe(
      true,
    );
    expect(groupDisplayText(bot("**加粗**和 `code`"))).toBe("加粗和 code");
    expect(isGroupPlainShortText(bot("# 标题"))).toBe(false);
    expect(isGroupPlainShortText(bot("- 第一项\n- 第二项"))).toBe(false);
    expect(isGroupPlainShortText(bot("第一段\n\n第二段"))).toBe(false);
    expect(isGroupPlainShortText(bot("> 引用"))).toBe(false);
    expect(isGroupPlainShortText(bot("```ts\nconst x = 1\n```"))).toBe(false);
    expect(isGroupPlainShortText(bot("| a | b |\n| - | - |\n| 1 | 2 |"))).toBe(false);
    expect(isGroupPlainShortText(bot("第一行\n第二行"))).toBe(false);
    expect(isGroupPlainShortText(bot("   "))).toBe(false);
    expect(
      isGroupPlainShortText(message("u", "普通一句话", "2026-01-01T09:00:00.000Z", "user")),
    ).toBe(true);
    expect(
      isGroupPlainShortText(message("u2", "第一行\n第二行", "2026-01-01T09:00:00.000Z", "user")),
    ).toBe(false);
  });

  it("reopens on any row boundary, hidden predecessor, window start, or detached anchor", () => {
    const before = message("a", "好。");
    const current = message("b", "嗯。", "2026-01-01T09:00:10.000Z");
    expect(canGroupContinue(before, current, { ...base, tz: "UTC" })).toBe(true);
    for (const option of [
      { beforeBoundary: true },
      { currentBoundary: true },
      { adjacent: false },
      { windowStart: true },
      { detached: true },
    ]) {
      expect(canGroupContinue(before, current, { ...base, tz: "UTC", ...option })).toBe(false);
    }
  });

  it("reads the display zone preference when no zone is passed", () => {
    const before = message("a", "晚安。", "2026-01-01T15:59:50.000Z");
    const current = message("b", "早。", "2026-01-01T16:00:05.000Z");
    flush(() => setTimeZonePreference("Asia/Shanghai"));
    try {
      expect(canGroupContinue(before, current, base)).toBe(false);
    } finally {
      flush(() => setTimeZonePreference("system"));
    }
  });
});
