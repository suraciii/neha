import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { declValue, findRules } from "@/test/cssAudit";

// The image viewer's rules belong to the viewer that wears them, so its styling
// never depends on another surface having imported the right sheet.
describe("the FileLightbox stylesheet", () => {
  it("carries the viewer's own rules instead of the Page viewer's", () => {
    const source = readFileSync(
      resolve(process.cwd(), "src/shared/ui/FileLightbox/FileLightbox.tsx"),
      "utf8",
    );
    expect(source).toContain('import "./FileLightbox.css";');

    const own = findRules(".file-lightbox__body", {
      path: "shared/ui/FileLightbox/FileLightbox.css",
    });
    expect(own.length).toBeGreaterThan(0);
    const body = own[0];
    expect(body && declValue(body, "display")).toBe("grid");
    expect(findRules(/\.file-lightbox/, { path: "shared/ui/PageViewer/PageViewer.css" })).toEqual(
      [],
    );
  });
});
