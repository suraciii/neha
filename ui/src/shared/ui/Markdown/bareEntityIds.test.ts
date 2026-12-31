import { describe, expect, it } from "vitest";
import { collectBareEntityIds } from "./bareEntityIds";
import { parseMarkdown } from "./parse";

function uuidv7(index: number): string {
  return `0190a5b0-1234-7abc-8def-${index.toString(16).padStart(12, "0")}`;
}

describe("collectBareEntityIds", () => {
  it("keeps a new id when a later text node repeats an allowed id near the cap", () => {
    const ids = Array.from({ length: 16 }, (_, index) => uuidv7(index + 1));
    const earlier = ids.slice(0, 15);
    const repeated = earlier[0] ?? "";
    const last = ids[15] ?? "";
    const source = [
      ...earlier.map((id) => `Paragraph ${id}`),
      `Repeat ${repeated} then ${last}`,
    ].join("\n\n");
    const parsed = parseMarkdown(source);
    if (parsed === null) throw new Error("expected Markdown to parse");

    const allowed = collectBareEntityIds(parsed.tree);

    expect(allowed.size).toBe(16);
    expect([...allowed]).toEqual(ids);
  });
});
