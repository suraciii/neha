import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { PackageView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { featuresForPackage } from "./features";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

function view(overrides: Partial<PackageView> = {}): PackageView {
  return {
    plugin: null,
    enabled: null,
    name: "email",
    version: "1.0.0",
    description: "Read, search, and send mail from your mailbox.",
    author: "Neha",
    homepage: null,
    digest: `sha256:${"1".repeat(64)}`,
    commit: null,
    source: "builtin://official",
    engines: null,
    compatible: true,
    icon: null,
    preview: null,
    servers: [],
    skills: [],
    skipped: [],
    ...overrides,
  };
}

const BUILT_INS = [
  ["email", 3],
  ["office", 3],
  ["coding", 3],
  ["github", 3],
  ["drawio", 2],
  ["excalidraw", 2],
  ["notion", 2],
  ["linear", 2],
  ["gmail", 2],
  ["fastmail", 2],
  ["sentry", 2],
  ["context7", 2],
] as const;

const TITLES: Record<string, { en: string[]; zh: string[] }> = {
  email: {
    en: ["Find mail", "Draft a reply", "Send email"],
    zh: ["查找邮件", "起草回复", "发送邮件"],
  },
  office: {
    en: ["Create Office files", "Edit an existing file", "Check before delivery"],
    zh: ["生成办公文档", "修改已有文档", "交付前检查"],
  },
  coding: {
    en: ["Set up coding agents", "Read and edit code", "Verify the result"],
    zh: ["配置编程工具", "阅读和修改代码", "验证结果"],
  },
  github: {
    en: ["Follow issues and pull requests", "Triage reviews", "Daily progress digest"],
    zh: ["跟进议题与拉取请求", "梳理代码评审", "定时进展简报"],
  },
  drawio: { en: ["Draw a flowchart", "Edit the diagram"], zh: ["画流程图", "编辑图表"] },
  excalidraw: { en: ["Sketch an idea", "Map a process"], zh: ["把想法画出来", "梳理流程"] },
  notion: { en: ["Find pages", "Edit content"], zh: ["查找资料", "编辑内容"] },
  linear: { en: ["Plan a project", "Track progress"], zh: ["规划项目", "跟踪进度"] },
  gmail: { en: ["Tidy the inbox", "Draft a reply"], zh: ["整理收件箱", "起草回复"] },
  fastmail: { en: ["Sort incoming mail", "Prepare a reply"], zh: ["整理来信", "准备回复"] },
  sentry: { en: ["Find exceptions", "Locate the error"], zh: ["查找异常", "定位错误"] },
  context7: { en: ["Read the docs", "See examples"], zh: ["查阅文档", "参考示例"] },
};

describe("package features", () => {
  it.each(BUILT_INS)("states the %s package's capabilities in both languages", (name, count) => {
    const english = featuresForPackage(view({ name }));
    expect(english).toHaveLength(count);
    expect(english.map((feature) => feature.title)).toEqual(TITLES[name]?.en);
    expect(english.every((feature) => feature.description !== "")).toBe(true);

    flush(() => setLocale("zh-CN"));
    const chinese = featuresForPackage(view({ name }));
    expect(chinese.map((feature) => feature.title)).toEqual(TITLES[name]?.zh);
    expect(chinese.every((feature) => feature.description !== "")).toBe(true);
  });

  it("keeps Email's send action behind the confirmed draft", () => {
    flush(() => setLocale("zh-CN"));
    const email = featuresForPackage(view());
    expect(email.map((feature) => [feature.icon, feature.title, feature.description])).toEqual([
      ["search", "查找邮件", "按发件人、主题或关键词搜索。"],
      ["edit", "起草回复", "Bot 写好草稿后，你可以直接修改。"],
      ["send", "发送邮件", "只有你确认草稿后，Bot 才会发送。"],
    ]);
  });

  it("does not change a package's features when its install state changes", () => {
    const preview = featuresForPackage(view({ enabled: null, plugin: null }));
    const installed = featuresForPackage(view({ enabled: true, plugin: "g1" }));
    const disabled = featuresForPackage(view({ enabled: false, plugin: "g1" }));
    expect(installed).toEqual(preview);
    expect(disabled).toEqual(preview);
  });

  it("never lends the built-in copy to another source's same-name package", () => {
    const external = featuresForPackage(
      view({
        name: "email",
        source: "https://example.com/email.zip",
        description: "A private mail bridge.",
      }),
    );
    expect(external).toEqual([
      { icon: "info", title: "About this plugin", description: "A private mail bridge." },
    ]);
  });

  it("falls back to the package's own components or real description", () => {
    const withComponents = featuresForPackage(
      view({
        name: "reports",
        source: "https://example.com/reports.zip",
        description: "Writes reports.",
        servers: [
          {
            server: null,
            name: "Reports",
            transport: "streamable-http",
            url: "https://mcp.example.com/reports",
            command: null,
          },
        ],
        skills: [{ skill: null, name: "Weekly report", description: "Writes the week's report." }],
      }),
    );
    expect(withComponents).toEqual([
      { icon: "book", title: "Weekly report", description: "Writes the week's report." },
      { icon: "server", title: "Reports", description: "https://mcp.example.com/reports" },
    ]);
    const descriptionOnly = featuresForPackage(
      view({
        name: "plain",
        source: "https://example.com/plain.zip",
        description: "Does one thing.",
      }),
    );
    expect(descriptionOnly).toEqual([
      { icon: "info", title: "About this plugin", description: "Does one thing." },
    ]);
    expect(
      featuresForPackage(
        view({ name: "empty", source: "https://example.com/empty.zip", description: null }),
      ),
    ).toEqual([]);
  });
});
