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

const K_POINTER = ':where(html[data-input-modality="pointer"])';
const K_KEYBOARD = ':where(html:not([data-input-modality="pointer"]))';

function composerRuleOrder(): ReturnType<typeof findFlatRules> {
  return findFlatRules(/./, { path: composerCss });
}

function ruleIndex(
  selector: string,
  predicate: (entry: ReturnType<typeof findFlatRules>[number]) => boolean,
): number {
  return composerRuleOrder().findIndex(
    (entry) => entry.selectors.includes(selector) && predicate(entry),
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

describe("A5 phone floating chrome", () => {
  const chatViewCss = "pages/chat/ui/ChatView.css";
  const threadViewCss = "pages/chat/ui/ThreadView.css";
  const timelineCss = "pages/chat/ui/chat/MessageTimeline.css";

  it("lays out the A5 composer as 44 / flexible / 44 with split and multiline tool rows", () => {
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__pill",
        "grid-template-columns",
        phoneMedia,
      ),
    ).toContain("var(--h-ctl-lg) minmax(0, 1fr) var(--h-ctl-lg)");
    expect(
      declarations(composerCss, ".composer.composer--a5 .composer__pill", "padding", phoneMedia),
    ).toContain("var(--sp-1)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__input",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("var(--a5-input-col)");
    expect(
      declarations(composerCss, ".composer.composer--a5 .composer__input", "grid-row", phoneMedia),
    ).toContain("var(--a5-input-row)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__draft-layer",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("var(--a5-input-col)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__draft-layer",
        "grid-row",
        phoneMedia,
      ),
    ).toContain("var(--a5-input-row)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__draft-layer",
        "min-width",
        phoneMedia,
      ),
    ).toContain("0");
    expect(
      declarations(composerCss, ".composer.composer--a5 .composer__attach", "grid-row", phoneMedia),
    ).toContain("var(--a5-tools-row)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__pill::before",
        "outline",
        phoneMedia,
      ),
    ).toContain("3px solid color-mix(in srgb, var(--bg) 40%, transparent)");
    for (const variant of ["split", "multiline"]) {
      const pill = `.composer.composer--a5.composer--${variant} .composer__pill`;
      expect(declarations(composerCss, pill, "border-radius", phoneMedia)).toContain(
        "var(--r-sheet)",
      );
      expect(declarations(composerCss, pill, "--a5-input-col", phoneMedia)).toContain("1 / -1");
      expect(declarations(composerCss, pill, "--a5-input-row", phoneMedia)).toContain("1");
      expect(declarations(composerCss, pill, "--a5-tools-row", phoneMedia)).toContain("2");
      expect(
        declarations(
          composerCss,
          `.composer.composer--a5.composer--${variant} .composer__input`,
          "padding",
          phoneMedia,
        ),
      ).toContain("var(--sp-2) var(--sp-3)");
    }
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__stop--split",
        "grid-column",
        phoneMedia,
      ),
    ).toContain("2");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__stop--split",
        "grid-row",
        phoneMedia,
      ),
    ).toContain("var(--a5-tools-row)");
    expect(
      declarations(
        composerCss,
        ".composer.composer--a5 .composer__pill:has(.composer__send--word)",
        "grid-template-columns",
        phoneMedia,
      ),
    ).toContain("var(--h-ctl-lg) minmax(0, 1fr) minmax(var(--h-ctl-lg), auto)");
  });

  it("keeps quoting and attachment rows separate and lets measuring beat them", () => {
    const quotePill = ".composer.composer--a5.composer--quoting .composer__pill";
    expect(declarations(composerCss, quotePill, "border-radius", phoneMedia)).toContain(
      "var(--r-sheet)",
    );
    expect(declarations(composerCss, quotePill, "--a5-input-row", phoneMedia)).toContain("2");
    expect(declarations(composerCss, quotePill, "--a5-tools-row", phoneMedia)).toContain("2");
    const attachPill = ".composer.composer--a5.composer--has-attachments .composer__pill";
    expect(declarations(composerCss, attachPill, "display", phoneMedia)).toContain("grid");
    expect(declarations(composerCss, attachPill, "row-gap", phoneMedia)).toContain(
      "var(--gap-detail)",
    );
    const bothPill =
      ".composer.composer--a5.composer--quoting.composer--has-attachments .composer__pill";
    expect(declarations(composerCss, bothPill, "--a5-quote-row", phoneMedia)).toContain("1");
    expect(declarations(composerCss, bothPill, "--a5-attach-row", phoneMedia)).toContain("2");
    expect(declarations(composerCss, bothPill, "--a5-input-row", phoneMedia)).toContain("3");
    expect(declarations(composerCss, bothPill, "--a5-tools-row", phoneMedia)).toContain("3");
    expect(declarations(composerCss, bothPill, "--a5-model-row", phoneMedia)).toContain("4");
    const measuringPill =
      ".composer.composer--a5.composer--measuring .composer__pill.composer__pill[data-drop]";
    expect(declarations(composerCss, measuringPill, "display", phoneMedia)).toContain("grid");
    expect(declarations(composerCss, measuringPill, "--a5-input-col", phoneMedia)).toContain("2");
    expect(declarations(composerCss, measuringPill, "--a5-tools-row", phoneMedia)).toContain("1");
  });

  it("floats the single Chat and Thread dock over a full-height stream with measured padding", () => {
    for (const [path, dockSelector, streamSelector] of [
      [chatViewCss, ".chat--single .dock", ".chat--single .chat__stream.chat__stream"],
      [threadViewCss, ".thread-view > .dock", ".thread-view .chat__stream.chat__stream"],
    ] as const) {
      expect(declarations(path, dockSelector, "position", "(max-width: 900px)")).toContain(
        "absolute",
      );
      expect(declarations(path, dockSelector, "inset", "(max-width: 900px)")).toContain("auto 0 0");
      expect(declarations(path, dockSelector, "padding", "(max-width: 900px)")).toContain(
        "0 var(--sp-4) var(--sp-3)",
      );
      expect(declarations(path, dockSelector, "pointer-events", "(max-width: 900px)")).toContain(
        "none",
      );
      if (path === chatViewCss) {
        expect(declarations(path, streamSelector, "padding-block", "(max-width: 900px)")).toContain(
          "calc(var(--top-depth, 52px) + var(--sp-3)) calc(var(--dock-depth, 64px) + var(--sp-3))",
        );
        expect(
          declarations(path, streamSelector, "padding-inline", "(max-width: 900px)"),
        ).toContain(
          "calc(var(--chat-gutter) + var(--chat-stream-shift, 0px)) calc(var(--chat-gutter) - var(--chat-stream-shift, 0px))",
        );
      } else {
        expect(declarations(path, streamSelector, "padding", "(max-width: 900px)")).toContain(
          "calc(var(--top-depth, 52px) + var(--sp-3)) var(--chat-gutter) calc(var(--dock-depth, 64px) + var(--sp-3))",
        );
      }
      expect(
        declarations(path, streamSelector, "scroll-padding-block", "(max-width: 900px)"),
      ).toContain(
        "calc(var(--top-depth, 52px) + var(--sp-3)) calc(var(--dock-depth, 64px) + var(--sp-3))",
      );
    }
    expect(
      declarations(chatViewCss, ".chat--single .dock > .composer", "width", "(max-width: 900px)"),
    ).toContain("min(100%, var(--chat-read))");
    expect(
      declarations(
        chatViewCss,
        ".chat--single .dock > .composer",
        "margin-bottom",
        "(max-width: 900px)",
      ),
    ).toContain("0");
    const reconnectTop = declarations(
      chatViewCss,
      ".app:has(.reconnect-notice) .chat--single .chat__stream.chat__stream",
      "padding-top",
      "(max-width: 900px)",
    ).map((value) => value.replace(/\(\s+/g, "(").replace(/\s+\)/g, ")"));
    expect(reconnectTop).toContain(
      "calc(var(--h-head-page) + var(--sp-3) + var(--reconnect-pill-height) + var(--sp-3))",
    );
    expect(declarations(composerCss, ".composer.composer--a5", "width", phoneMedia)).toContain(
      "100%",
    );
    expect(declarations(composerCss, ".composer.composer--a5", "margin", phoneMedia)).toContain(
      "0",
    );
  });

  it("places the dock jump as a 44px raised circle above the composer", () => {
    expect(declarations(timelineCss, ".dock > .jump", "width", "(max-width: 900px)")).toContain(
      "var(--h-ctl-lg)",
    );
    expect(declarations(timelineCss, ".dock > .jump", "height", "(max-width: 900px)")).toContain(
      "var(--h-ctl-lg)",
    );
    expect(declarations(timelineCss, ".dock > .jump", "margin", "(max-width: 900px)")).toContain(
      "0 auto calc(var(--sp-2) + 2px)",
    );
    expect(
      declarations(
        timelineCss,
        ".chat__return.chat__return--jump",
        "border-radius",
        "(max-width: 900px)",
      ),
    ).toContain("var(--r-pill)");
    expect(
      declarations(
        timelineCss,
        ".chat__return.chat__return--jump",
        "background",
        "(max-width: 900px)",
      ),
    ).toContain("var(--raised)");
    expect(
      declarations(
        timelineCss,
        ".chat__return.chat__return--jump",
        "box-shadow",
        "(max-width: 900px)",
      ),
    ).toContain("var(--elev-composer)");
    expect(declarations(timelineCss, ".chat__return-dot", "width", "(max-width: 900px)")).toContain(
      "7px",
    );
    expect(
      declarations(timelineCss, ".chat__return-dot", "height", "(max-width: 900px)"),
    ).toContain("7px");
  });
});

describe("composer focus modality branches", () => {
  it("keeps the general pill's pointer lift and keyboard ring mutually exclusive", () => {
    const pointerSelector = `${K_POINTER} .composer__pill:has(.composer__input:focus)`;
    const keyboardSelector = `${K_KEYBOARD} .composer__pill:has(.composer__input:focus-visible)`;
    const forcedNone = "(forced-colors: none)";

    expect(declarations(composerCss, pointerSelector, "box-shadow", forcedNone)).toEqual([
      "var(--elev-composer-focus)",
    ]);
    expect(declarations(composerCss, keyboardSelector, "box-shadow", forcedNone)).toEqual([
      "var(--focus-ring)",
    ]);

    // The old ungated elevation rule is gone in normal colors; forced colors
    // keeps its system Highlight outline only.
    const oldPillFocus = findFlatRules(".composer__pill:has(.composer__input:focus)", {
      path: composerCss,
    });
    expect(oldPillFocus.length).toBeGreaterThan(0);
    expect(
      oldPillFocus.every((entry) =>
        entry.media.some((query) => /forced-colors\s*:\s*active/.test(query)),
      ),
    ).toBe(true);

    // The inner textarea clears its own ring; the pill owns the single ring.
    expect(
      declarations(composerCss, ".composer:focus-within .composer__input", "outline"),
    ).toContain("none");
    expect(
      declarations(composerCss, ".composer:focus-within .composer__input", "box-shadow"),
    ).toContain("none");

    // Self-drawn button rings are gated as well and never target the pill.
    for (const selector of [
      `${K_KEYBOARD} :is(.chat__head, .composer, .chat__bot-actions) button:focus-visible`,
      `${K_KEYBOARD} .activity__head:focus-visible`,
    ]) {
      expect(declarations(composerCss, selector, "box-shadow", forcedNone)).toContain(
        "var(--focus-ring)",
      );
    }
    expect(findFlatRules(".activity__head:focus-visible", { path: composerCss })).toHaveLength(0);
  });

  it("never lights the pill from a focused button or :focus-within", () => {
    const pillRules = composerRuleOrder().filter((entry) =>
      entry.selectors.some((selector) => selector.includes(".composer__pill")),
    );
    expect(pillRules.length).toBeGreaterThan(0);
    for (const entry of pillRules) {
      const drawsPill = entry.declarations.some(
        (declaration) =>
          declaration.prop === "box-shadow" &&
          /var\(--focus-ring\)|var\(--elev-composer-focus\)/.test(declaration.value),
      );
      if (!drawsPill) continue;
      for (const selector of entry.selectors) {
        expect(selector).not.toContain(":focus-within");
        expect(selector).toContain(":has(.composer__input:");
      }
    }
    const buttonRingRules = composerRuleOrder().filter((entry) =>
      entry.selectors.some(
        (selector) =>
          selector.includes("button:focus-visible") ||
          selector.includes(".composer__next-suggestion:focus-visible"),
      ),
    );
    expect(buttonRingRules.length).toBeGreaterThan(0);
    for (const entry of buttonRingRules) {
      for (const selector of entry.selectors) {
        expect(selector).not.toContain(".composer__pill");
      }
    }
  });

  it("orders the Group pointer branch before its contrast and keyboard rules", () => {
    const pointerSelector = `${K_POINTER} .chat--group .composer__pill:has(.composer__input:focus)`;
    const keyboardSelector = `${K_KEYBOARD} .chat--group .composer__pill:has(.composer__input:focus-visible)`;
    const contrastMedia = "(prefers-contrast: more) and (forced-colors: none)";
    const pointerMedia = "(max-width: 900px) and (forced-colors: none)";

    const pointer = ruleIndex(
      pointerSelector,
      (entry) =>
        entry.media.includes(pointerMedia) &&
        entry.declarations.some((declaration) => declaration.prop === "box-shadow"),
    );
    const contrast = ruleIndex(
      pointerSelector,
      (entry) =>
        entry.media.includes(contrastMedia) &&
        entry.declarations.some((declaration) => declaration.prop === "outline"),
    );
    const keyboard = ruleIndex(keyboardSelector, (entry) =>
      entry.media.includes("(forced-colors: none)"),
    );
    expect(pointer).toBeGreaterThanOrEqual(0);
    expect(contrast).toBeGreaterThan(pointer);
    expect(keyboard).toBeGreaterThan(contrast);

    expect(declarations(composerCss, pointerSelector, "box-shadow", pointerMedia)).toEqual([
      "var(--elev-composer-focus)",
    ]);
    expect(declarations(composerCss, pointerSelector, "outline", contrastMedia)).toEqual([
      "2px solid var(--ink)",
    ]);
    expect(declarations(composerCss, pointerSelector, "box-shadow", contrastMedia)).toEqual([
      "none",
    ]);
    expect(declarations(composerCss, keyboardSelector, "outline", "(forced-colors: none)")).toEqual(
      ["none"],
    );
    expect(
      declarations(composerCss, keyboardSelector, "box-shadow", "(forced-colors: none)"),
    ).toEqual(["var(--focus-ring)"]);

    // The dead :focus:not(:focus-visible) branch is gone.
    expect(
      findFlatRules(
        /\.chat--group \.composer__pill:has\(\.composer__input:focus:not\(:focus-visible\)\)/,
        {
          path: composerCss,
        },
      ),
    ).toHaveLength(0);
  });

  it("puts A5 pointer activation after its base pill and gates the A5 keyboard ring", () => {
    const pointerSelector = `${K_POINTER} .composer.composer--a5 .composer__pill:has(.composer__input:focus)`;
    const keyboardSelector = `${K_KEYBOARD} .composer.composer--a5 .composer__pill:has(.composer__input:focus-visible)`;
    const groupContrastSelector = `${K_POINTER} .chat--group .composer.composer--a5 .composer__pill:has(.composer__input:focus)`;

    const base = ruleIndex(
      ".composer.composer--a5 .composer__pill",
      (entry) =>
        entry.media.includes(phoneMedia) &&
        entry.declarations.some(
          (declaration) =>
            declaration.prop === "box-shadow" &&
            declaration.value.trim() === "var(--elev-composer)",
        ),
    );
    const pointer = ruleIndex(
      pointerSelector,
      (entry) =>
        entry.media.includes(phoneMedia) &&
        entry.media.includes("(forced-colors: none)") &&
        entry.declarations.some((declaration) => declaration.prop === "box-shadow"),
    );
    const keyboard = ruleIndex(
      keyboardSelector,
      (entry) => entry.media.includes(phoneMedia) && entry.media.includes("(forced-colors: none)"),
    );
    const groupContrast = ruleIndex(groupContrastSelector, (entry) =>
      entry.media.includes("(prefers-contrast: more) and (forced-colors: none)"),
    );
    expect(base).toBeGreaterThanOrEqual(0);
    expect(pointer).toBeGreaterThan(base);
    expect(keyboard).toBeGreaterThan(base);
    expect(groupContrast).toBeGreaterThan(pointer);
    expect(groupContrast).toBeGreaterThan(keyboard);

    expect(
      declarations(composerCss, pointerSelector, "box-shadow", "(forced-colors: none)"),
    ).toEqual(["var(--elev-composer-focus)"]);
    expect(
      declarations(composerCss, keyboardSelector, "box-shadow", "(forced-colors: none)"),
    ).toEqual(["var(--focus-ring)"]);
    expect(
      declarations(
        composerCss,
        groupContrastSelector,
        "outline",
        "(prefers-contrast: more) and (forced-colors: none)",
      ),
    ).toEqual(["2px solid var(--ink)"]);
    expect(
      declarations(
        composerCss,
        groupContrastSelector,
        "box-shadow",
        "(prefers-contrast: more) and (forced-colors: none)",
      ),
    ).toEqual(["none"]);

    for (const button of ["attach", "mic", "voice", "stop"]) {
      const selector = `${K_KEYBOARD} .composer.composer--a5 .composer__${button}:focus-visible`;
      expect(declarations(composerCss, selector, "box-shadow", "(forced-colors: none)")).toContain(
        "var(--focus-ring)",
      );
    }
    expect(
      declarations(
        composerCss,
        `${K_KEYBOARD} .composer.composer--a5 .btn.composer__send:focus-visible`,
        "box-shadow",
        "(forced-colors: none)",
      ),
    ).toContain("var(--focus-ring)");
    expect(
      declarations(
        composerCss,
        `${K_KEYBOARD} .composer__next-suggestion:focus-visible`,
        "box-shadow",
        "(forced-colors: none)",
      ),
    ).toContain("var(--focus-ring)");
  });
});
