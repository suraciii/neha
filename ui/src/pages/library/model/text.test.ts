import { describe, expect, it } from "vitest";
import { categoryLabel, packageDescription, packageName } from "./text";

describe("plugin text", () => {
  it("localizes built-in categories and leaves an unknown index category readable", () => {
    expect(categoryLabel("coding", "zh-CN")).toBe("编程");
    expect(categoryLabel("coding", "en-US")).toBe("Coding");
    expect(categoryLabel("project-management", "zh-CN")).toBe("项目管理");
    expect(categoryLabel("communication", "zh-CN")).toBe("通信");
    expect(categoryLabel("communication", "en-US")).toBe("Communication");
    expect(categoryLabel("custom_tools", "zh-CN")).toBe("Custom tools");
    expect(categoryLabel(null, "zh-CN")).toBe("其他");
    expect(categoryLabel("knowledge", "en-US")).toBe("Knowledge");
  });

  it("localizes a built-in description but keeps another package's own words", () => {
    expect(packageDescription("claude-code", "English manifest", "zh-CN")).toContain("Claude Code");
    expect(packageDescription("codex", "English manifest", "zh-CN")).toContain("Codex");
    expect(packageDescription("pi", "English manifest", "zh-CN")).toContain("Pi");
    expect(packageDescription("context7", "English manifest", "zh-CN")).toContain("库文档");
    expect(packageDescription("fastmail", "English manifest", "zh-CN")).toContain("审阅");
    expect(packageDescription("gmail", "English manifest", "zh-CN")).toContain("收件箱");
    expect(packageDescription("private-index", "English manifest", "zh-CN")).toBe(
      "English manifest",
    );
  });

  it("names built-in packages with their official casing and keeps every other name", () => {
    expect(
      [
        "claude-code",
        "codex",
        "context7",
        "excalidraw",
        "fastmail",
        "gmail",
        "linear",
        "notion",
        "pi",
        "sentry",
      ].map(packageName),
    ).toEqual([
      "Claude Code",
      "Codex",
      "Context7",
      "Excalidraw",
      "Fastmail",
      "Gmail",
      "Linear",
      "Notion",
      "Pi",
      "Sentry",
    ]);
    expect(packageName("private-index")).toBe("private-index");
    expect(packageName("Private-Index")).toBe("Private-Index");
    expect(packageName("")).toBe("");
  });

  it("does not read an inherited object key as a known package", () => {
    expect(packageName("constructor")).toBe("constructor");
    expect(packageName("toString")).toBe("toString");
    expect(packageDescription("constructor", "English manifest", "zh-CN")).toBe("English manifest");
    expect(categoryLabel("constructor", "zh-CN")).toBe("Constructor");
  });
});
