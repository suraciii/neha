// M1–M4 structural regression for the unified message-image layout and the
// short-text + multi-image bubble width rule. Real 1440/390/320 geometry is
// measured in Chromium; these tests pin the DOM contract and CSS rule.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { FileSummary, Group, Message } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf } from "@/test/builders";
import { message, testGroup, view } from "./ChatView.testkit";

function imageFile(id: string, name = `${id}.png`): FileSummary {
  return fileOf({ id, chat: "h1", name, media_type: "image/png" });
}

function files(...ids: string[]): Record<string, FileSummary> {
  return Object.fromEntries(ids.map((id) => [id, imageFile(id)]));
}

function imageMessage(
  id: string,
  author: "bot" | "user",
  text: string,
  ids: string[],
  at = "2026-01-01T00:01:00.000Z",
): Message {
  return {
    ...message(text, author, at, id),
    file: ids[0] ?? null,
    files: ids,
  };
}

const timelineCss = readFileSync(
  resolve(process.cwd(), "src/pages/chat/ui/chat/MessageTimeline.css"),
  "utf8",
);
const messageFilesCss = readFileSync(
  resolve(process.cwd(), "src/widgets/message-files/ui/MessageFiles.css"),
  "utf8",
);

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("M1–M4 message image structure", () => {
  it("keeps short text + multi-image bubbles on the unified non-single image layout", () => {
    const screen = view({
      messages: [
        imageMessage("m1", "bot", "Picked", ["i1", "i2"]),
        imageMessage("m2", "bot", "Three", ["i3", "i4", "i5"], "2026-01-01T00:02:00.000Z"),
      ],
      files: files("i1", "i2", "i3", "i4", "i5"),
    });
    const groups = screen.container.querySelectorAll<HTMLElement>('[data-enhanced="true"]');
    expect(groups).toHaveLength(2);
    const two = groups[0];
    expect(two?.dataset.layout).toBe("two");
    expect(two?.dataset.foldable).toBe("false");
    expect(two?.querySelector("[data-image-stack]")).toBeNull();
    const three = groups[1];
    expect(three?.dataset.layout).toBe("two");
    expect(three?.dataset.foldable).toBe("true");
    expect(three?.querySelector("[data-image-stack]")).toBeTruthy();
  });

  it("applies the same image rules in a Group and keeps single images outside the width rule", () => {
    const group: Group = testGroup();
    const screen = view({
      group,
      messages: [
        imageMessage("m1", "user", "Look", ["i1", "i2", "i3", "i4", "i5"]),
        imageMessage("m2", "bot", "Small", ["s1"], "2026-01-01T00:02:00.000Z"),
      ],
      files: files("i1", "i2", "i3", "i4", "i5", "s1"),
    });
    const groups = screen.container.querySelectorAll<HTMLElement>('[data-enhanced="true"]');
    expect(groups).toHaveLength(2);
    const five = groups[0];
    expect(five?.dataset.layout).toBe("three");
    expect(five?.dataset.foldable).toBe("true");
    expect(five?.dataset.foldTier).toBe("5");
    expect(five?.querySelectorAll("[data-image-leaf]")).toHaveLength(5);
    const single = groups[1];
    expect(single?.dataset.layout).toBe("single");
    expect(single?.dataset.foldable).toBe("false");
    expect(single?.querySelector("[data-image-stack]")).toBeNull();
    expect(single?.querySelector("[data-image-toggle]")).toBeNull();
    expect(single?.querySelector('[data-layout="single"] [data-file]')).toBeTruthy();
  });

  it("pins the bubble width rule and the 400px fold threshold", () => {
    expect(timelineCss).toContain(
      '.chat__bubble:has(> .message-files > .message-images:not([data-layout="single"]))',
    );
    expect(timelineCss).toContain("inline-size: min(100%, 472px);");
    expect(timelineCss).not.toContain("data-image-orientation");
    expect(timelineCss).not.toContain("width: 148px;");
    expect(messageFilesCss).toContain("@container images (width < 400px)");
    expect(messageFilesCss).toContain("container: images / inline-size;");
    expect(messageFilesCss).toContain("--fold-box-w: 186px;");
    expect(messageFilesCss).toContain("--fold-box-h: 168px;");
    expect(messageFilesCss).toContain("--fold-leaf: 156px;");
  });
});
