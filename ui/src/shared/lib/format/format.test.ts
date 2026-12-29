import type { Root, RootContent } from "mdast";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmFromMarkdown } from "mdast-util-gfm";
import { gfm } from "micromark-extension-gfm";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  byteSize,
  cacheHitPercent,
  compactTokens,
  dateTimeLabel,
  dayLabel,
  isToday,
  plainPreview,
  timeOfDay,
  tokenCount,
  zonedDayNumber,
} from "./format";

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 10, 26, 12, 0, 0));
});

afterEach(() => {
  vi.useRealTimers();
});

describe("dayLabel", () => {
  it("names today with its date", () => {
    expect(dayLabel(new Date().toISOString())).toMatch(/^Today · /);
  });

  it("names today in Chinese", () => {
    expect(dayLabel(new Date().toISOString(), "zh-CN")).toMatch(/^今天 · \d+ 月 \d+ 日$/);
  });

  it("names another day in Chinese with its weekday", () => {
    expect(dayLabel("2026-11-24T12:00:00.000Z", "zh-CN", "UTC")).toBe("11 月 24 日 周二");
  });

  it("names another day in English with its weekday", () => {
    expect(dayLabel("2026-11-24T12:00:00.000Z", "en-US", "UTC")).toBe("Tue, Nov 24");
  });

  it("asks the named zone's calendar day, not the host's", () => {
    // Shanghai has already turned to Jan 2 while New York is still on Jan 1.
    vi.setSystemTime(new Date("2026-01-02T02:00:00.000Z"));
    const at = "2026-01-01T14:00:00.000Z";
    expect(dayLabel(at, "en-US", "America/New_York")).toBe("Today · Jan 1");
    expect(dayLabel(at, "zh-CN", "Asia/Shanghai")).toBe("1 月 1 日 周四");
  });

  it("does not invent a date for an invalid value", () => {
    expect(dayLabel("not a date", "en-US", "UTC")).toBe("");
  });
});

describe("timeOfDay", () => {
  it("uses a 24-hour clock in the named zone", () => {
    const at = "2026-01-01T00:30:00.000Z";
    expect(timeOfDay(at, "Asia/Shanghai")).toBe("08:30");
    expect(timeOfDay(at, "America/New_York")).toBe("19:30");
  });

  it("uses the reader's clock by default", () => {
    expect(timeOfDay(new Date(2026, 10, 26, 9, 44).toISOString())).toBe("09:44");
  });
});

describe("isToday", () => {
  it("compares calendar days in the named zone", () => {
    const now = new Date("2026-01-01T00:30:00.000Z");
    const later = new Date("2026-01-01T12:00:00.000Z");
    expect(isToday(later, "Asia/Shanghai", now)).toBe(true);
    expect(isToday(later, "America/New_York", now)).toBe(false);
  });

  it("uses the reader's clock by default", () => {
    expect(isToday(new Date())).toBe(true);
  });

  it("does not read an unreadable timestamp as today", () => {
    // A damaged timestamp must not reach the formatter: formatToParts throws
    // on an Invalid Date, and the Chat timeline asks about every message.
    const invalid = new Date("not a time");
    expect(isToday(invalid)).toBe(false);
    expect(isToday(new Date(), "UTC", invalid)).toBe(false);
  });
});

describe("zonedDayNumber", () => {
  it("gives the calendar day in the named zone", () => {
    const at = new Date("2026-01-01T20:00:00.000Z");
    // Shanghai has already turned to Jan 2 while UTC is still on Jan 1.
    expect(zonedDayNumber(at, "Asia/Shanghai")).toBe(zonedDayNumber(at, "UTC") + 1);
  });

  it("keeps a DST day one day while the calendar turns at local midnight", () => {
    // 2026-03-08 in New York is 23 hours long.
    const springStart = new Date("2026-03-08T05:30:00.000Z"); // 00:30 EST
    const springEnd = new Date("2026-03-09T03:30:00.000Z"); // 23:30 EDT
    expect(zonedDayNumber(springEnd, "America/New_York")).toBe(
      zonedDayNumber(springStart, "America/New_York"),
    );
    expect(zonedDayNumber(new Date("2026-03-09T04:30:00.000Z"), "America/New_York")).toBe(
      zonedDayNumber(springStart, "America/New_York") + 1,
    );

    // 2026-11-01 in New York is 25 hours long.
    const fallStart = new Date("2026-11-01T04:30:00.000Z"); // 00:30 EDT
    const fallEnd = new Date("2026-11-02T04:30:00.000Z"); // 23:30 EST
    expect(zonedDayNumber(fallEnd, "America/New_York")).toBe(
      zonedDayNumber(fallStart, "America/New_York"),
    );
  });

  it("treats a damaged timestamp as no day instead of asking Intl", () => {
    expect(zonedDayNumber(new Date("not a time"), "UTC")).toBeNaN();
  });
});

describe("tokenCount", () => {
  it("groups thousands and uses the English singular and plural", () => {
    expect(tokenCount(1, "en-US")).toBe("1 token");
    expect(tokenCount(0, "en-US")).toBe("0 tokens");
    expect(tokenCount(1_234_567, "en-US")).toBe("1,234,567 tokens");
  });

  it("keeps token as the unit in Chinese", () => {
    expect(tokenCount(1, "zh-CN")).toBe("1 个 Token");
    expect(tokenCount(12_345, "zh-CN")).toBe("12,345 个 Token");
  });
});

describe("dateTimeLabel", () => {
  it("uses the named zone's date and a 24-hour time", () => {
    const at = "2026-01-01T00:30:00.000Z";
    expect(dateTimeLabel(at, "en-US", "Asia/Shanghai")).toBe("Jan 1, 2026, 08:30");
    expect(dateTimeLabel(at, "en-US", "America/New_York")).toBe("Dec 31, 2025, 19:30");
    expect(dateTimeLabel(at, "zh-CN", "Asia/Shanghai")).toBe("2026 年 1 月 1 日 08:30");
    expect(dateTimeLabel(at, "zh-CN", "America/New_York")).toBe("2025 年 12 月 31 日 19:30");
  });

  it("writes midnight as 00:00", () => {
    // 2026-01-01 00:00 at UTC+8.
    const midnight = "2025-12-31T16:00:00.000Z";
    expect(dateTimeLabel(midnight, "en-US", "Asia/Shanghai")).toBe("Jan 1, 2026, 00:00");
    expect(dateTimeLabel(midnight, "zh-CN", "Asia/Shanghai")).toBe("2026 年 1 月 1 日 00:00");
  });

  it("uses the reader's clock by default and spaces Chinese date units", () => {
    const at = new Date(2026, 0, 1, 9, 30).toISOString();
    expect(dateTimeLabel(at, "en-US")).toBe("Jan 1, 2026, 09:30");
    expect(dateTimeLabel(at, "zh-CN")).toBe("2026 年 1 月 1 日 09:30");
    const late = new Date(2026, 11, 4, 23, 6, 59).toISOString();
    expect(dateTimeLabel(late, "zh-CN")).toBe("2026 年 12 月 4 日 23:06");
  });

  it("does not invent a time for an invalid value", () => {
    expect(dateTimeLabel("not a date", "en-US", "UTC")).toBe("");
  });
});

describe("plainPreview", () => {
  it("strips Markdown headings, emphasis, code, and links for single-line previews", () => {
    expect(plainPreview("## 结论\n社区 (**Hacker News**) [原文](https://example.com) `ok`")).toBe(
      "结论 社区 (Hacker News) 原文 ok",
    );
    expect(plainPreview("- [x] Done\n> Quoted line")).toBe("Done Quoted line");
  });

  it("keeps the text around inline triple backticks and drops a real fence line", () => {
    // A fence only opens a line: three backticks inside a sentence are inline
    // code, and the words after them must survive the preview.
    expect(plainPreview("准备 ```inline``` 继续")).toBe("准备 inline 继续");
    expect(plainPreview("```js\nconst ready = true;\n```\nDone")).toBe("const ready = true; Done");
  });

  it("strips emphasis that wraps across lines and single-marker emphasis", () => {
    expect(plainPreview("**done\nand dusted** for *now*")).toBe("done and dusted for now");
    expect(plainPreview("an _aside_ and snake_case")).toBe("an aside and snake_case");
  });

  it("drops markers an answer cut off before closing", () => {
    expect(plainPreview("half **bold")).toBe("half bold");
    expect(plainPreview("half `code")).toBe("half code");
    expect(plainPreview("half ~~struck")).toBe("half struck");
  });

  it("leaves ordinary text that only looks like emphasis", () => {
    expect(plainPreview("2 * 3 * 4")).toBe("2 * 3 * 4");
    expect(plainPreview("2**10")).toBe("2**10");
    expect(plainPreview("*.md")).toBe("*.md");
    expect(plainPreview("foo__bar")).toBe("foo__bar");
    expect(plainPreview("**bold**")).toBe("bold");
  });

  it("matches the Markdown parser's text on intraword emphasis", () => {
    // The parser decides what is emphasis; the preview shows that same text
    // without leaking the markers, keeping the two rules aligned.
    const samples = [
      "foo**bold**bar",
      "*emph*text",
      "~~strike~~text",
      "**bold**text",
      "***both***",
      "an _aside_ and snake_case",
      "2 * 3 * 4",
      "2**10",
      "*.md",
      "foo__bar",
      "**done\nand dusted** for *now*",
    ];
    for (const sample of samples) {
      expect(plainPreview(sample)).toBe(markdownText(sample));
    }
  });

  it("strips raw screen-context blocks and uses the clean user body or joined headers", () => {
    const singleWithBody = [
      "[Screen context: Chrome — Exam #15 — Q15]",
      "URL: https://grading.example/q15",
      "Student formula",
      "",
      "Please **grade** step 2",
    ].join("\n");
    expect(plainPreview(singleWithBody)).toBe("Please grade step 2");

    const multiWithBody = [
      "[Screen context: Chrome — Paper 1]",
      "Text 1",
      "",
      "[Screen context: Chrome — Paper 2]",
      "URL: https://grading.example/2",
      "",
      "Compare both",
    ].join("\n");
    expect(plainPreview(multiWithBody)).toBe("Compare both");

    const singleNoBody = ["[Screen context: Preview — Exam #12]", "Formula snippet"].join("\n");
    expect(plainPreview(singleNoBody)).toBe("Preview — Exam #12");

    const multiNoBody = [
      "[Screen context: Chrome — Paper 1]",
      "",
      "[Screen context: Chrome — Paper 2]",
    ].join("\n");
    expect(plainPreview(multiNoBody)).toBe("Chrome — Paper 1 · Chrome — Paper 2");

    const bidiNoBody = "[Screen context: Chrome — \u202efdp.exe]";
    expect(plainPreview(bidiNoBody)).toBe("Chrome — \\u{202e}fdp.exe");
  });
});

function markdownText(source: string): string {
  const tree = fromMarkdown(source, {
    extensions: [gfm()],
    mdastExtensions: [gfmFromMarkdown()],
  });
  const walk = (node: Root | RootContent): string => {
    if (node.type === "text" || node.type === "inlineCode" || node.type === "code") {
      return node.value;
    }
    const children = "children" in node ? node.children : [];
    return children.map(walk).join("");
  };
  return walk(tree).replace(/\s+/g, " ").trim();
}

describe("compactTokens", () => {
  it("uses three significant digits per unit", () => {
    expect(compactTokens(0)).toBe("0");
    expect(compactTokens(940)).toBe("940");
    expect(compactTokens(1_000)).toBe("1K");
    expect(compactTokens(1_250)).toBe("1.25K");
    expect(compactTokens(12_480)).toBe("12.5K");
    expect(compactTokens(75_940)).toBe("75.9K");
    expect(compactTokens(278_450)).toBe("278K");
    expect(compactTokens(5_271_189)).toBe("5.27M");
    expect(compactTokens(1_200_000_000)).toBe("1.2B");
  });

  it("preserves trailing integer zeros when rounding uses zero decimal digits", () => {
    expect(compactTokens(10_000)).toBe("10K");
    expect(compactTokens(100_000)).toBe("100K");
    expect(compactTokens(120_000)).toBe("120K");
    expect(compactTokens(200_000)).toBe("200K");
    expect(compactTokens(100_000_000)).toBe("100M");
    expect(compactTokens(1_000_000_000_000)).toBe("1000B");
  });

  it("carries rounding into the next unit instead of printing four digits", () => {
    expect(compactTokens(999_950)).toBe("1M");
    expect(compactTokens(999_999)).toBe("1M");
    expect(compactTokens(1_999_999)).toBe("2M");
  });

  it("treats non-finite and negative counts as zero", () => {
    expect(compactTokens(Number.NaN)).toBe("0");
    expect(compactTokens(-5)).toBe("0");
  });
});

describe("cacheHitPercent", () => {
  it("measures the cached share of input tokens", () => {
    expect(
      cacheHitPercent({ uncached_input: 2_710_000, cache_read: 2_490_000, cache_write: 0 }),
    ).toBe(47.9);
    expect(cacheHitPercent({ uncached_input: 50, cache_read: 50 })).toBe(50);
  });

  it("never rounds a nearly-all-cached ratio up to a false 100%", () => {
    expect(cacheHitPercent({ uncached_input: 4, cache_read: 9_996 })).toBe(99.9);
    expect(cacheHitPercent({ uncached_input: 0, cache_read: 9_996 })).toBe(100);
  });

  it("returns null when the Run reported no input tokens", () => {
    expect(cacheHitPercent({ uncached_input: 0, cache_read: 0, cache_write: 0 })).toBeNull();
  });
});

describe("byteSize", () => {
  it("formats bytes with compact binary units", () => {
    expect(byteSize(0)).toBe("0 B");
    expect(byteSize(940)).toBe("940 B");
    expect(byteSize(4_915)).toBe("4.8 KB");
    expect(byteSize(43_315)).toBe("42.3 KB");
    expect(byteSize(1_048_550)).toBe("1 MB");
    expect(byteSize(1_048_575)).toBe("1 MB");
    expect(byteSize(2_097_152)).toBe("2 MB");
  });
});
