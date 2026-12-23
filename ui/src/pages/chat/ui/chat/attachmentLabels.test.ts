import { describe, expect, it } from "vitest";
import { attachmentLabels } from "./attachmentLabels";

describe("pending File labels", () => {
  it("keeps both language and revision when a series includes several of each", () => {
    const labels = attachmentLabels([
      "春季发布会-中文初稿-v1.md",
      "春季发布会-英文初稿-v1.md",
      "春季发布会-中文确认版-v2.md",
      "春季发布会-英文确认版-v2.md",
      "notes.txt",
    ]);
    expect(labels.map(({ name, version }) => [name, version])).toEqual([
      ["中文初稿", "v1"],
      ["英文初稿", "v1"],
      ["中文确认版", "v2"],
      ["英文确认版", "v2"],
      ["notes.txt", ""],
    ]);
  });

  it("separates complete versions and extensions before comparing the names", () => {
    const labels = attachmentLabels([
      "Budget Q2 - v7.md",
      "Budget Q2 - v8.md",
      "Budget Q2 - v8.1.pdf",
    ]);
    expect(labels.map(({ version, extension }) => [version, extension])).toEqual([
      ["v7", "md"],
      ["v8", "md"],
      ["v8.1", "pdf"],
    ]);
  });

  it("preserves the ends of lone names and does not invent a file type or revision", () => {
    expect(attachmentLabels(["春季发布会-中文渠道确认版-v3.md"])[0]).toMatchObject({
      name: "中文渠道确认版",
      version: "v3",
      extension: "md",
    });
    expect(attachmentLabels(["quarterly-report-123.45"])[0]).toMatchObject({
      name: "123.45",
      extension: "",
    });
    expect(attachmentLabels(["release-v10-v20.md"])[0]).toMatchObject({
      name: "release-v10-v20",
      version: "",
    });
  });

  it("does not split the distinguishing Unicode character", () => {
    const labels = attachmentLabels([
      "تقرير-عربي-v1.md",
      "تقرير-إنجليزي-v1.md",
      "报告-😀版本-v2.md",
      "报告-😃版本-v2.md",
    ]);
    expect(labels.map(({ name }) => name)).toEqual(["عربي", "إنجليزي", "😀版本", "😃版本"]);
  });
});
