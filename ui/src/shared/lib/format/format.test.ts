import type { Root, RootContent } from "mdast";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmFromMarkdown } from "mdast-util-gfm";
import { gfm } from "micromark-extension-gfm";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { dateTimeLabel, dayLabel, firstName, plainPreview, timeOfDay, tokenCount } from "./format";

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 10, 26, 12, 0, 0));
});

afterEach(() => {
  vi.useRealTimers();
});

describe("firstName", () => {
  it("keeps a single name", () => {
    expect(firstName("Ada")).toBe("Ada");
  });

  it("takes the first word of a full name", () => {
    expect(firstName("Ada Lovelace")).toBe("Ada");
  });

  it("trims surrounding space", () => {
    expect(firstName("  Grace Hopper  ")).toBe("Grace");
  });
});

describe("dayLabel", () => {
  it("names today with its date", () => {
    expect(dayLabel(new Date().toISOString())).toMatch(/^Today · /);
  });

  it("names today in Chinese", () => {
    expect(dayLabel(new Date().toISOString(), "zh-CN")).toMatch(/^今天 · \d+ 月 \d+ 日$/);
  });

  it("names another day in Chinese with its weekday", () => {
    expect(dayLabel(new Date(2026, 10, 24, 12).toISOString(), "zh-CN")).toBe("11 月 24 日 周二");
  });

  it("names another day in English with its weekday", () => {
    expect(dayLabel(new Date(2026, 10, 24, 12).toISOString(), "en-US")).toBe("Tue, Nov 24");
  });
});

describe("timeOfDay", () => {
  it("uses a 24-hour clock", () => {
    expect(timeOfDay(new Date(2026, 10, 26, 9, 44).toISOString())).toBe("09:44");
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
  it("uses the reader's date and a 24-hour time", () => {
    const at = new Date(2026, 0, 1, 9, 30).toISOString();
    expect(dateTimeLabel(at, "en-US")).toBe("Jan 1, 2026, 09:30");
    expect(dateTimeLabel(at, "zh-CN")).toBe("2026 年 1 月 1 日 09:30");
    const midnight = new Date(2026, 0, 1, 0, 0).toISOString();
    expect(dateTimeLabel(midnight, "en-US")).toBe("Jan 1, 2026, 00:00");
  });

  it("spaces Chinese date units and omits seconds", () => {
    const at = new Date(2026, 11, 4, 23, 6, 59).toISOString();
    expect(dateTimeLabel(at, "zh-CN")).toBe("2026 年 12 月 4 日 23:06");
  });

  it("does not invent a time for an invalid value", () => {
    expect(dateTimeLabel("not a date", "en-US")).toBe("");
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
