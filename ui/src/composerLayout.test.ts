import { describe, expect, it } from "vitest";
import { findFlatRules } from "@/test/cssAudit";

const composerCss = "pages/chat/ui/chat/Composer.css";
const taskDialogCss = "pages/boards/ui/TaskDialog.css";
const phoneMedia = "(max-width: 560px)";

function declarations(path: string, selector: string, prop: string, media?: string): string[] {
  return findFlatRules(selector, { path, ...(media === undefined ? {} : { media }) }).flatMap(
    (entry) =>
      entry.declarations
        .filter((declaration) => declaration.prop === prop)
        .map((declaration) => declaration.value.trim().replace(/\s+/g, " ")),
  );
}

describe("phone composer layout", () => {
  it("caps the shared composer textarea and scrolls the overflow inside it", () => {
    expect(declarations(composerCss, ".composer__input", "max-height")).toContain("132px");
    expect(declarations(composerCss, ".composer__input", "overflow-y")).toContain("auto");
    expect(declarations(composerCss, ".composer__input", "field-sizing")).toContain("content");
  });

  it("gives a multi-line 1:1 or Thread draft its own row above the controls on a phone", () => {
    const pill = findFlatRules(
      ".composer:not(.composer--group).composer--multiline .composer__pill",
      { path: composerCss, media: phoneMedia },
    );
    expect(
      pill.some((entry) =>
        entry.declarations.some(
          (declaration) => declaration.prop === "display" && declaration.value.trim() === "grid",
        ),
      ),
    ).toBe(true);
    expect(
      pill.some((entry) =>
        entry.declarations.some(
          (declaration) =>
            declaration.prop === "border-radius" && declaration.value.trim() === "var(--r-sheet)",
        ),
      ),
    ).toBe(true);
    expect(
      declarations(
        composerCss,
        ".composer:not(.composer--group) .composer__field",
        "display",
        phoneMedia,
      ),
    ).toContain("contents");
    expect(
      declarations(
        composerCss,
        ".composer:not(.composer--group) .composer__input",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("1 / -1");
    expect(
      declarations(
        composerCss,
        ".composer:not(.composer--group) .composer__input",
        "grid-row",
        phoneMedia,
      ),
    ).toContain("1");
    expect(
      declarations(
        composerCss,
        ".composer:not(.composer--group) .composer__mic",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("3");
    expect(
      declarations(
        composerCss,
        ".composer:not(.composer--group) .composer__send",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("4");
    expect(
      findFlatRules(".chat--single .composer--multiline .composer__pill", {
        path: composerCss,
      }),
    ).toHaveLength(0);
    expect(
      findFlatRules(
        ".composer--group .composer__pill:has(.composer__attach):not(:has(.composer__send)) .composer__input",
        { path: composerCss, media: "(max-width: 900px)" },
      ),
    ).toHaveLength(1);
    expect(
      findFlatRules(
        ".chat--group .composer__pill:has(.composer__attach):not(:has(.composer__send)) .composer__input",
        { path: composerCss, media: "(max-width: 900px)" },
      ),
    ).toHaveLength(0);
  });

  it("keeps a composed Group draft in quote → rail → input order", () => {
    const groupCss = "pages/chat/ui/chat/Composer.group.css";
    expect(
      declarations(groupCss, ".composer--group.composer--composed .composer__quote", "order"),
    ).toEqual(["-3"]);
    expect(
      declarations(
        groupCss,
        ".composer--group.composer--composed .composer-attachments-wrap",
        "order",
      ),
    ).toEqual(["-2"]);
    expect(
      declarations(
        groupCss,
        ".composer--group.composer--composed .composer-attachments-wrap",
        "inline-size",
      ),
    ).toEqual(["calc(100% + 2 * var(--sp-2))"]);
    expect(
      declarations(
        groupCss,
        ".composer--group.composer--composed .composer-attachments-wrap",
        "margin-inline",
      ),
    ).toEqual(["calc(-1 * var(--sp-2))"]);
    expect(
      declarations(groupCss, ".composer--group.composer--composed .composer__input", "order"),
    ).toEqual(["-1"]);
  });

  it("keeps the attached quote controls compact only on phones", () => {
    expect(
      findFlatRules(".composer--has-attachments .composer__quote-open", {
        path: composerCss,
      }).filter((entry) => entry.media.length === 0),
    ).toHaveLength(0);
    for (const control of ["open", "clear", "undo"]) {
      expect(
        declarations(
          composerCss,
          `.composer--has-attachments .composer__quote-${control}`,
          "min-height",
          "(max-width: 900px)",
        ),
      ).toEqual(["var(--h-ctl-lg)"]);
    }
  });

  it("keeps the Task reply pill radius fixed as its draft grows and scrolls the cap", () => {
    expect(declarations(taskDialogCss, ".task-dialog__input", "max-height")).toContain(
      "calc(var(--h-ctl-lg) * 3)",
    );
    expect(declarations(taskDialogCss, ".task-dialog__input", "overflow-y")).toContain("auto");
    expect(declarations(taskDialogCss, ".task-dialog__type", "border-radius")).toEqual([
      "var(--r-composer)",
    ]);
  });

  it("stacks a multi-line Task reply above its controls on a phone", () => {
    const type = findFlatRules(".task-dialog__composer--multiline .task-dialog__type", {
      path: taskDialogCss,
      media: phoneMedia,
    });
    expect(
      type.some((entry) =>
        entry.declarations.some(
          (declaration) => declaration.prop === "display" && declaration.value.trim() === "grid",
        ),
      ),
    ).toBe(true);
    expect(
      type.some((entry) =>
        entry.declarations.some(
          (declaration) =>
            declaration.prop === "border-radius" && declaration.value.trim() === "var(--r-sheet)",
        ),
      ),
    ).toBe(true);
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--multiline .task-dialog__input",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("1 / -1");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--multiline .task-dialog__input",
        "grid-row",
        phoneMedia,
      ),
    ).toContain("1");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--multiline .task-dialog__input",
        "padding-inline-end",
        phoneMedia,
      ),
    ).toContain("var(--sp-3)");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--multiline .task-dialog__mic",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("2");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--multiline .task-dialog__send",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("3");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--measuring .task-dialog__input",
        "field-sizing",
        phoneMedia,
      ),
    ).toContain("fixed");
    expect(
      declarations(
        taskDialogCss,
        ".task-dialog__composer--measuring .task-dialog__input",
        "padding-inline-end",
        phoneMedia,
      ),
    ).toContain("0");
    expect(
      declarations(taskDialogCss, ".task-dialog__input", "transition-property", phoneMedia),
    ).toContain("none");
  });
});
