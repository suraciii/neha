import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import {
  liveSuggestionsFrom,
  STATIC_SUGGESTION_KEYS,
  suggestionIcon,
  templateSuggestionsFrom,
} from "./suggestions";

afterEach(() => flush(() => setLocale("en-US")));

// The Space owns the static fallback strings; read them from the Rust source
// rather than keeping a second hardcoded copy here, so the immediate copy and
// the backend fallback cannot drift apart.
function rustFallback(locale: "zh" | "en"): string[] {
  const source = readFileSync(
    resolve(process.cwd(), "..", "crates", "neha-space", "src", "commands", "suggestions.rs"),
    "utf8",
  );
  const arm = new RegExp(`Self::${locale === "zh" ? "Zh" : "En"} => \\[([\\s\\S]*?)\\]`).exec(
    source,
  );
  const body = arm?.[1];
  if (body === undefined) throw new Error(`the ${locale} static fallback is missing`);
  return [...body.matchAll(/"([^"]+)"/g)].map((match) => match[1] ?? "");
}

describe("empty-chat suggestions", () => {
  it("mirrors the Rust static fallback in both languages", () => {
    expect(STATIC_SUGGESTION_KEYS).toHaveLength(3);
    for (const [locale, tag] of [
      ["en-US", "en"],
      ["zh-CN", "zh"],
    ] as const) {
      flush(() => setLocale(locale));
      expect(STATIC_SUGGESTION_KEYS.map((key) => t(key))).toEqual(rustFallback(tag));
    }
  });

  it("accepts a Model answer with three suggestions and a template answer with one to three", () => {
    expect(
      liveSuggestionsFrom({
        suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
        from_model: true,
      }),
    ).toEqual(["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"]);
    // A server fallback, a malformed shape, or an empty item keeps the client
    // copy untouched.
    expect(liveSuggestionsFrom({ suggestions: ["a", "b", "c"] })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a", "b", "c"], from_model: false })).toBeNull();
    expect(
      liveSuggestionsFrom({
        suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
        from_model: false,
        from_template: true,
      }),
    ).toEqual(["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"]);
    // An imported Bot's starter prompts may carry one or two entries.
    expect(liveSuggestionsFrom({ suggestions: ["Only one"], from_template: true })).toEqual([
      "Only one",
    ]);
    expect(liveSuggestionsFrom({ suggestions: ["First", "Second"], from_template: true })).toEqual([
      "First",
      "Second",
    ]);
    expect(
      liveSuggestionsFrom({
        suggestions: ["  First  ", " Second "],
        from_template: true,
      }),
    ).toEqual(["First", "Second"]);
    expect(liveSuggestionsFrom({ suggestions: [], from_template: true })).toBeNull();
    expect(
      liveSuggestionsFrom({ suggestions: ["a", "b", "c", "d"], from_template: true }),
    ).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["", "Second"], from_template: true })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a", "b"], from_model: true })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a"], from_model: true })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a", "b", "c", "d"], from_model: true })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a", "", "c"], from_model: true })).toBeNull();
    expect(liveSuggestionsFrom({ suggestions: ["a", 2, "c"], from_model: true })).toBeNull();
    expect(liveSuggestionsFrom(null)).toBeNull();
    expect(liveSuggestionsFrom("not an answer")).toBeNull();
  });

  it("reads a Bot's own starter prompts in order, trimmed, within one to three", () => {
    expect(templateSuggestionsFrom([" Only one "])).toEqual(["Only one"]);
    expect(templateSuggestionsFrom(["First", " Second "])).toEqual(["First", "Second"]);
    expect(templateSuggestionsFrom(["First", "Second", "Third"])).toEqual([
      "First",
      "Second",
      "Third",
    ]);
    expect(templateSuggestionsFrom([])).toBeNull();
    expect(templateSuggestionsFrom(["", "  "])).toBeNull();
    expect(templateSuggestionsFrom(undefined)).toBeNull();
    expect(templateSuggestionsFrom(["First", "Second", "Third", "Fourth"])).toEqual([
      "First",
      "Second",
      "Third",
    ]);
  });

  it("leads each starting prompt with the icon for its kind or position", () => {
    expect([0, 1, 2].map((index) => suggestionIcon(index, false))).toEqual([
      "edit",
      "sparkles",
      "calendar",
    ]);
    expect([0, 1, 2].map((index) => suggestionIcon(index, true))).toEqual([
      "message",
      "book",
      "clock",
    ]);
  });
});
