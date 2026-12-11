import { describe, expect, it } from "vitest";
import { categoryLabel, packageDescription } from "./text";

describe("plugin text", () => {
  it("localizes built-in categories and leaves an unknown index category readable", () => {
    expect(categoryLabel("project-management", "zh-CN")).toBe("项目管理");
    expect(categoryLabel("communication", "zh-CN")).toBe("通信");
    expect(categoryLabel("communication", "en-US")).toBe("Communication");
    expect(categoryLabel("custom_tools", "zh-CN")).toBe("Custom tools");
    expect(categoryLabel(null, "zh-CN")).toBe("其他");
    expect(categoryLabel("knowledge", "en-US")).toBe("Knowledge");
  });

  it("localizes a built-in description but keeps another package's own words", () => {
    expect(packageDescription("context7", "English manifest", "zh-CN")).toBe(
      "查询最新的库文档和代码示例。",
    );
    expect(packageDescription("fastmail", "English manifest", "zh-CN")).toContain("Fastmail");
    expect(packageDescription("gmail", "English manifest", "zh-CN")).toContain("Gmail");
    expect(packageDescription("private-index", "English manifest", "zh-CN")).toBe(
      "English manifest",
    );
  });
});
