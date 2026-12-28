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

  it("normalizes CRLF line endings and keeps chip-only messages with textPreview backward compatible", () => {
    const raw = [
      "[Screen context: Preview — Exam #12]",
      "URL: https://grading.example/exam/12",
      "Line 1",
      "Line 2",
    ].join("\r\n");

    expect(parseScreenContextMessage(raw)).toEqual({
      contexts: [
        {
          header: "Preview — Exam #12",
          url: "https://grading.example/exam/12",
          textPreview: "Line 1\nLine 2",
        },
      ],
      body: "",
    });

    const withBody = ["[Screen context: Chrome — Doc]", "Captured line", "", "Explain this."].join(
      "\r\n",
    );
    expect(parseScreenContextMessage(withBody)).toEqual({
      contexts: [{ header: "Chrome — Doc", url: null, textPreview: "Captured line" }],
      body: "Explain this.",
    });
  });

  it("only promotes a URL line immediately after the header when it uses http or https", () => {
    const spoofedScheme = [
      "[Screen context: Notes — Snippet]",
      "URL: javascript:alert(1)",
      "Body snippet",
      "",
      "Check this",
    ].join("\n");
    expect(parseScreenContextMessage(spoofedScheme)).toEqual({
      contexts: [
        {
          header: "Notes — Snippet",
          url: null,
          textPreview: "URL: javascript:alert(1)\nBody snippet",
        },
      ],
      body: "Check this",
    });

    const spoofedLaterLine = [
      "[Screen context: Notes — Snippet]",
      "First preview line",
      "URL: https://spoofed.example/path",
      "",
      "Check this",
    ].join("\n");
    expect(parseScreenContextMessage(spoofedLaterLine)).toEqual({
      contexts: [
        {
          header: "Notes — Snippet",
          url: null,
          textPreview: "First preview line\nURL: https://spoofed.example/path",
        },
      ],
      body: "Check this",
    });

    const validHttp = [
      "[Screen context: Local — Dev]",
      "URL: HTTP://localhost:3000/status",
      "OK",
    ].join("\n");
    expect(parseScreenContextMessage(validHttp)).toEqual({
      contexts: [
        {
          header: "Local — Dev",
          url: "HTTP://localhost:3000/status",
          textPreview: "OK",
        },
      ],
      body: "",
    });
  });
});
