import { describe, expect, it } from "vitest";
import {
  categoryLabel,
  displayPackageName,
  packageDescription,
  packageKeywords,
  packageName,
} from "./text";

describe("plugin text", () => {
  it("localizes built-in categories and leaves an unknown index category readable", () => {
    expect(categoryLabel("project-management", "zh-CN")).toBe("项目管理");
    expect(categoryLabel("communication", "zh-CN")).toBe("通信");
    expect(categoryLabel("communication", "en-US")).toBe("Communication");
    expect(categoryLabel("custom_tools", "zh-CN")).toBe("Custom tools");
    expect(categoryLabel(null, "zh-CN")).toBe("其他");
    expect(categoryLabel("knowledge", "en-US")).toBe("Knowledge");
    expect(categoryLabel("development", "zh-CN")).toBe("开发");
    expect(categoryLabel("development", "en-US")).toBe("Development");
    expect(categoryLabel("productivity", "zh-CN")).toBe("办公");
    expect(categoryLabel("productivity", "en-US")).toBe("Productivity");
  });

  it("localizes a built-in description but keeps another package's own words", () => {
    expect(packageDescription("context7", "English manifest", "zh-CN")).toContain("库文档");
    expect(packageDescription("email", "English manifest", "zh-CN")).toContain("草稿");
    expect(packageDescription("email", "English manifest", "en-US")).toContain("mailbox");
    expect(packageDescription("fastmail", "English manifest", "zh-CN")).toContain("审阅");
    expect(packageDescription("gmail", "English manifest", "zh-CN")).toContain("收件箱");
    expect(packageDescription("github", "English manifest", "en-US")).toBe(
      "Triage GitHub issues, pull requests, and reviews",
    );
    expect(packageDescription("github", "English manifest", "zh-CN")).toContain("拉取请求");
    expect(packageDescription("coding", "English manifest", "zh-CN")).toContain("本机编程工具");
    expect(packageDescription("coding", "English manifest", "en-US")).toBe(
      "Read, edit, and verify software through local coding agents, or install and configure them",
    );
    expect(packageDescription("drawio", "English manifest", "zh-CN")).toContain("白板");
    expect(packageDescription("office", "English manifest", "zh-CN")).toContain("Word");
    expect(packageDescription("office", "English manifest", "zh-CN")).toContain("PDF");
    expect(packageDescription("office", "English manifest", "en-US")).toBe(
      "Create, edit, and check Word, PowerPoint, Excel, and PDF files",
    );
    expect(packageDescription("private-index", "English manifest", "zh-CN")).toBe(
      "English manifest",
    );
  });

  it("names built-in packages with their official casing and keeps every other name", () => {
    expect(
      [
        "email",
        "context7",
        "drawio",
        "excalidraw",
        "fastmail",
        "gmail",
        "github",
        "linear",
        "notion",
        "office",
        "sentry",
      ].map((name) => packageName(name)),
    ).toEqual([
      "Email",
      "Context7",
      "draw.io",
      "Excalidraw",
      "Fastmail",
      "Gmail",
      "GitHub",
      "Linear",
      "Notion",
      "Office",
      "Sentry",
    ]);
    expect(packageName("coding", "en-US")).toBe("Coding");
    expect(packageName("coding", "zh-CN")).toBe("编程");
    expect(packageName("email", "en-US")).toBe("Email");
    expect(packageName("email", "zh-CN")).toBe("邮箱");
    expect(packageName("office", "en-US")).toBe("Office");
    expect(packageName("office", "zh-CN")).toBe("办公文档");
    expect(packageName("private-index")).toBe("private-index");
    expect(packageName("Private-Index")).toBe("Private-Index");
    expect(packageName("")).toBe("");
  });

  it("keeps localized official names inside the official index and reads other sources as written", () => {
    expect(displayPackageName("coding", "builtin://official", "zh-CN")).toBe("编程");
    expect(displayPackageName("coding", "builtin://official", "en-US")).toBe("Coding");
    expect(displayPackageName("coding", "https://example.com/coding.zip", "zh-CN")).toBe("coding");
    expect(displayPackageName("office", "builtin://official", "zh-CN")).toBe("办公文档");
    expect(displayPackageName("office", "builtin://official", "en-US")).toBe("Office");
  });

  it("does not read an inherited object key as a known package", () => {
    expect(packageName("constructor")).toBe("constructor");
    expect(packageName("toString")).toBe("toString");
    expect(packageDescription("constructor", "English manifest", "zh-CN")).toBe("English manifest");
    expect(categoryLabel("constructor", "zh-CN")).toBe("Constructor");
  });

  it("localizes the search keywords of a built-in package only by its official name", () => {
    expect(packageKeywords("drawio", "zh-CN")).toEqual(
      expect.arrayContaining(["流程图", "白板", "架构图"]),
    );
    expect(packageKeywords("gmail", "zh-CN")).toEqual(
      expect.arrayContaining(["邮箱", "邮件", "收件箱"]),
    );
    expect(packageKeywords("github", "zh-CN")).toEqual(
      expect.arrayContaining(["议题", "拉取请求", "代码评审", "持续集成", "提交"]),
    );
    expect(packageKeywords("github", "en-US")).toEqual(
      expect.arrayContaining(["github", "issues", "pull-requests", "reviews", "ci", "checks"]),
    );
    expect(packageKeywords("email", "zh-CN")).toEqual(
      expect.arrayContaining(["邮箱", "邮件", "收件箱", "IMAP", "发信"]),
    );
    expect(packageKeywords("email", "en-US")).toEqual(
      expect.arrayContaining(["email", "inbox", "imap", "smtp"]),
    );
    expect(packageKeywords("coding", "zh-CN")).toEqual(
      expect.arrayContaining([
        "编程",
        "代码助手",
        "agy",
        "Antigravity",
        "OpenCode",
        "Claude",
        "Codex",
      ]),
    );
    expect(packageKeywords("coding", "en-US")).toEqual(
      expect.arrayContaining([
        "coding",
        "dsh",
        "pi",
        "claude",
        "codex",
        "agy",
        "antigravity",
        "opencode",
      ]),
    );
    expect(packageKeywords("context7", "zh-CN")).toEqual(
      expect.arrayContaining(["开发文档", "库文档"]),
    );
    expect(packageKeywords("drawio", "en-US")).toEqual(
      expect.arrayContaining(["flowchart", "whiteboard"]),
    );
    expect(packageKeywords("notion", "zh-CN")).toEqual(
      expect.arrayContaining(["笔记", "文档", "表格"]),
    );
    expect(packageKeywords("linear", "zh-CN")).toEqual(expect.arrayContaining(["任务", "项目"]));
    expect(packageKeywords("sentry", "zh-CN")).toEqual(expect.arrayContaining(["错误", "监控"]));
    expect(packageKeywords("office", "zh-CN")).toEqual(
      expect.arrayContaining(["办公", "文档", "PPT", "Word", "Excel", "PDF", "课件", "教案"]),
    );
    expect(packageKeywords("office", "en-US")).toEqual(
      expect.arrayContaining([
        "office",
        "word",
        "excel",
        "powerpoint",
        "pdf",
        "document",
        "presentation",
        "spreadsheet",
      ]),
    );
    expect(packageKeywords("constructor", "zh-CN")).toEqual([]);
    expect(packageKeywords("private-index", "zh-CN")).toEqual([]);
  });
});
