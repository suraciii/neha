import { describe, expect, it } from "vitest";

import { formatCompanionContextsPrompt } from "./desktopCompanion";

describe("formatCompanionContextsPrompt", () => {
  it("returns original text unchanged when no Point-and-Chat contexts are attached", () => {
    expect(formatCompanionContextsPrompt("Hello", [])).toBe("Hello");
    expect(formatCompanionContextsPrompt("Hello", undefined)).toBe("Hello");
  });

  it("prepends structured app, URL, and text context before the user's question", () => {
    const formatted = formatCompanionContextsPrompt("Why did this fail?", [
      {
        id: "ctx-1",
        appName: "Google Chrome",
        windowTitle: "CI Run #42",
        role: "article",
        label: "Failure summary",
        url: "https://ci.example.test/runs/42",
        textPreview: "Error: ECONNREFUSED 127.0.0.1:5432",
        bounds: { x: 0, y: 0, width: 320, height: 120 },
        image: null,
      },
    ]);
    expect(formatted).toBe(
      [
        "[Screen context: Google Chrome — CI Run #42 — Failure summary]",
        "URL: https://ci.example.test/runs/42",
        "Error: ECONNREFUSED 127.0.0.1:5432",
        "",
        "Why did this fail?",
      ].join("\n"),
    );
  });
});
