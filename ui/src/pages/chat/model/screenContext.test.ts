import { describe, expect, it } from "vitest";

import { parseScreenContextMessage } from "./screenContext";

describe("parseScreenContextMessage", () => {
  it("returns null for ordinary messages or hand-typed brackets", () => {
    expect(parseScreenContextMessage("Hello")).toBeNull();
    expect(parseScreenContextMessage("[Note] something")).toBeNull();
    expect(parseScreenContextMessage("[Screen context: ]")).toBeNull();
    expect(parseScreenContextMessage("[Screen context: unclosed\nhello")).toBeNull();
  });

  it("extracts a single context block with URL, text preview, and user body", () => {
    const raw = [
      "[Screen context: Google Chrome — Exam #15 — Question 15]",
      "URL: https://grading.example/paper/42",
      "m v^2 / 2 = F s",
      "Final answer: 12 m/s",
      "",
      "Grade this step by step.",
    ].join("\n");

    expect(parseScreenContextMessage(raw)).toEqual({
      contexts: [
        {
          header: "Google Chrome — Exam #15 — Question 15",
          url: "https://grading.example/paper/42",
          textPreview: "m v^2 / 2 = F s\nFinal answer: 12 m/s",
        },
      ],
      body: "Grade this step by step.",
    });
  });

  it("handles multiple context blocks and empty user body (one-keystroke grading send)", () => {
    const raw = [
      "[Screen context: Chrome — Paper 1]",
      "",
      "[Screen context: Chrome — Paper 2]",
      "URL: https://grading.example/paper/2",
    ].join("\n");

    expect(parseScreenContextMessage(raw)).toEqual({
      contexts: [
        { header: "Chrome — Paper 1", url: null, textPreview: "" },
        {
          header: "Chrome — Paper 2",
          url: "https://grading.example/paper/2",
          textPreview: "",
        },
      ],
      body: "",
    });
  });
});
