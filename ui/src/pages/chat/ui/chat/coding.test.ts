import { afterEach, describe, expect, it } from "vitest";
import type { Message, ThreadSummary } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { codingDirectoryOptions, shortVisiblePreview } from "./coding";

const TRUNCATED = "I could not answer: the Provider cut the reply at its output limit";

function messageOf(id: string, text: string): Message {
  return {
    id,
    chat: "g1",
    author: { kind: "bot", id: "b1" },
    acting: null,
    text,
    file: null,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: id,
  };
}

function summaryOf(id: string, preview: string): ThreadSummary {
  return {
    thread: { id, chat: "g1", preview },
    status: "idle",
  } as unknown as ThreadSummary;
}

function options(messages: Message[], summaries: ThreadSummary[]) {
  return codingDirectoryOptions({
    chat: "g1",
    group: true,
    bot: null,
    bots: [],
    computers: [],
    messages,
    summaries,
  });
}

afterEach(() => {
  setLocale("en-US");
});

describe("codingDirectoryOptions", () => {
  it("localizes failure previews for topics and messages while keeping ordinary prose", () => {
    setLocale("zh-CN");
    const directory = options(
      [messageOf("m1", TRUNCATED), messageOf("m2", "Normal prose")],
      [summaryOf("t1", TRUNCATED), summaryOf("t2", "Normal topic")],
    );
    expect(directory.topicTitle?.("t1")).toBe(shortVisiblePreview(t("chat.failure.truncated")));
    expect(directory.messagePreview?.("m1")).toBe(shortVisiblePreview(t("chat.failure.truncated")));
    expect(directory.topicTitle?.("t2")).toBe("Normal topic");
    expect(directory.messagePreview?.("m2")).toBe("Normal prose");
    expect(directory.topicTitle?.("t1")).not.toContain("Provider cut");
  });

  it("follows a locale switch on the next read", () => {
    const messages = [messageOf("m1", TRUNCATED)];
    const summaries = [summaryOf("t1", TRUNCATED)];
    setLocale("zh-CN");
    expect(options(messages, summaries).topicTitle?.("t1")).toBe(
      shortVisiblePreview(t("chat.failure.truncated")),
    );
    setLocale("en-US");
    expect(options(messages, summaries).topicTitle?.("t1")).toBe(
      shortVisiblePreview(t("chat.failure.truncated")),
    );
    expect(options(messages, summaries).messagePreview?.("m1")).toBe(
      shortVisiblePreview(t("chat.failure.truncated")),
    );
  });
});
