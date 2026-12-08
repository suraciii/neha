import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type FlatRule, findFlatRules, readAllSheets } from "@/test/cssAudit";
import Markdown from "./Markdown";
import { MARKDOWN_TEXT_LIMIT } from "./parse";

afterEach(cleanup);

function view(text: string) {
  return render(() => <Markdown text={text} />);
}

const sheets = readAllSheets();
const styles = "shared/ui/Markdown/Markdown.css";

function flatRules(selector: string | RegExp): FlatRule[] {
  return findFlatRules(selector, { path: styles }, sheets).filter(
    (entry) => entry.media.length === 0,
  );
}

// The one rule a selector names, preferring a rule that carries the selector
// alone over a grouped rule that also matches it.
function rule(selector: string): FlatRule {
  const wanted = selector.trim().replace(/\s+/g, " ");
  const found = flatRules(selector);
  const exact = found.find(
    (entry) => entry.selectors.length === 1 && entry.selectors[0] === wanted,
  );
  const match = exact ?? found[0];
  if (!match) throw new Error(`no ${selector} rule in ${styles}`);
  return match;
}

function style(entry: FlatRule, property: string): string | undefined {
  const declarations = entry.declarations.filter((node) => node.prop === property);
  return declarations.at(-1)?.value;
}

// [ids, classes, elements]: enough of the cascade's specificity to tell the
// table's alignment modifiers from the default rule they override.
function specificity(selector: string): [number, number, number] {
  const ids = selector.match(/#[\w-]+/g)?.length ?? 0;
  const classes = selector.match(/\.[\w-]+|\[[^\]]*\]|:(?!:)[\w-]+/g)?.length ?? 0;
  const elements =
    (selector.match(/(?:^|[\s>+~])[a-zA-Z][\w-]*/g)?.length ?? 0) +
    (selector.match(/::[\w-]+/g)?.length ?? 0);
  return [ids, classes, elements];
}

function outranks(left: [number, number, number], right: [number, number, number]): boolean {
  for (let index = 0; index < left.length; index += 1) {
    const difference = (left[index] ?? 0) - (right[index] ?? 0);
    if (difference !== 0) return difference > 0;
  }
  return false;
}

describe("Message Markdown", () => {
  it("leaves a plain paragraph on the existing pre-wrap text path", () => {
    const screen = view("first line\nsecond line");
    const text = screen.container.querySelector(".chat__text");
    expect(text?.className).not.toContain("chat__text--markdown");
    expect(text?.textContent).toBe("first line\nsecond line");
  });

  it("keeps a plain paragraph's escapes and entities decoded", () => {
    const screen = view("\\*literal\\* &amp;");
    const text = screen.container.querySelector(".chat__text");
    expect(text?.className).not.toContain("chat__text--markdown");
    expect(text?.textContent).toBe("*literal* &");
  });

  it("renders the supported block and inline grammar", () => {
    const screen = view(`# Plan

First **line**
second line with \`code\`.

- one
- two

> quote

---

1. first
2. second

| A | B |
| :- | -: |
| 1 | 2 |

\`\`\`bash
echo hi
\`\`\`
`);
    const markdown = screen.container.querySelector(".chat__text--markdown");
    expect(markdown).toBeTruthy();
    expect(screen.container.querySelector("h2")?.textContent).toBe("Plan");
    expect(screen.container.querySelector("strong")?.textContent).toBe("line");
    expect(screen.container.querySelector(".md-inline-code")?.textContent).toBe("code");
    expect(screen.container.querySelectorAll(".md-list")).toHaveLength(2);
    expect(screen.container.querySelector(".md-quote")?.textContent).toContain("quote");
    expect(screen.container.querySelector(".md-hr")).toBeTruthy();
    expect(screen.container.querySelector("th")?.textContent).toBe("A");
    expect(screen.container.querySelector("tbody .md-cell--right")?.textContent).toBe("2");
    const table = screen.container.querySelector(".md-table");
    expect(table?.getAttribute("aria-label")).toBe("Message table");
    expect(table?.getAttribute("tabindex")).toBe("0");
    expect(screen.container.querySelector(".md-code")?.textContent).toContain("echo hi");
    expect(screen.container.querySelectorAll("br").length).toBeGreaterThan(0);
  });

  it("lets GFM column alignment outrank the table's left default", () => {
    const screen = view("| A | B | C |\n| :- | :-: | -: |\n| 1 | 2 | 3 |");
    const classes = (selector: string) =>
      [...screen.container.querySelectorAll(selector)].map((cell) => cell.getAttribute("class"));
    expect(classes(".md-table th")).toEqual([
      "md-cell",
      "md-cell md-cell--center",
      "md-cell md-cell--right",
    ]);
    expect(classes(".md-table td")).toEqual([
      "md-cell",
      "md-cell md-cell--center",
      "md-cell md-cell--right",
    ]);

    const base = rule(".md-table th, .md-table td");
    expect(style(base, "text-align")).toBe("left");
    for (const [selector, align] of [
      [".md-table .md-cell--center", "center"],
      [".md-table .md-cell--right", "right"],
    ] as const) {
      const entry = rule(selector);
      expect(style(entry, "text-align")).toBe(align);
      for (const arm of base.selectors) {
        expect(
          outranks(specificity(entry.selectors[0] ?? selector), specificity(arm)),
          `${selector} must outrank ${arm}`,
        ).toBe(true);
      }
    }
  });

  it("keeps a task's checkbox and text on one row with blocks under the text", () => {
    const screen = view("- [x] done\n  - nested");
    const item = screen.container.querySelector(".md-li--task");
    if (!item) throw new Error("no task list item");
    const children = [...item.children];
    expect(children.map((child) => child.tagName)).toEqual(["INPUT", "P", "UL"]);
    const text = children[1];
    expect(text?.classList.contains("md-p")).toBe(true);
    const nested = children[2] as Element;
    expect(nested.classList.contains("md-list")).toBe(true);

    const grid = rule(".md-li--task");
    expect(style(grid, "display")).toBe("grid");
    expect(style(grid, "grid-template-columns")).toBe("auto minmax(0, 1fr)");
    expect(style(grid, "gap")).toBe("0 8px");
    expect(style(grid, "align-items")).toBe("start");

    // Whatever rule places a task item's blocks, the nested list takes the
    // text column rather than the checkbox's first column.
    const placements = flatRules(/^\.md-li--task\s*>/).filter((entry) =>
      entry.selectors.some((selector) => nested.matches(selector)),
    );
    expect(placements.some((entry) => style(entry, "grid-column") === "2")).toBe(true);
  });

  it("wraps long data cells inside bounded widths while headers stay single-line", () => {
    const long = "word ".repeat(40).trim();
    const screen = view(`| Header |\n| - |\n| ${long} |`);
    expect(screen.container.querySelector(".md-table th")?.textContent).toBe("Header");
    expect(screen.container.querySelector(".md-table td")?.textContent).toBe(long);

    const base = rule(".md-table th, .md-table td");
    expect(style(base, "white-space")).toBeUndefined();
    expect(style(rule(".md-table th"), "white-space")).toBe("nowrap");
    const cell = rule(".md-table td");
    expect(style(cell, "white-space")).toBe("normal");
    expect(style(cell, "min-width")).toBe("80px");
    expect(style(cell, "max-width")).toBe("280px");
    expect(style(cell, "overflow-wrap")).toBe("anywhere");
  });

  it("draws code focus rings inset inside the clipped block", () => {
    const screen = view("```js\nconsole.log(1)\n```");
    expect(screen.container.querySelector(".md-code__copy")).toBeTruthy();
    expect(screen.container.querySelector(".md-code pre")?.getAttribute("tabindex")).toBe("0");
    for (const selector of [".md-code__copy:focus-visible", ".md-code pre:focus-visible"]) {
      const entry = rule(selector);
      expect(style(entry, "outline"), selector).toBe("2px solid var(--attention)");
      expect(style(entry, "outline-offset"), selector).toBe("-2px");
    }
    expect(style(rule(".md-table:focus-visible"), "outline-offset")).toBe("2px");
  });

  it("sets the fourth heading step on the functional type size", () => {
    const screen = view("#### Detail");
    const heading = screen.container.querySelector(".md-heading--4");
    expect(heading?.tagName).toBe("H5");
    expect(heading?.textContent).toBe("Detail");
    expect(style(rule(".md-heading--4"), "font-size")).toBe("var(--text-sm)");
  });

  it("keeps paragraph spacing inside a multi-paragraph list item", () => {
    const screen = view("- first\n\n  second\n\n- next");
    const item = screen.container.querySelector(".md-li");
    if (!item) throw new Error("no list item");
    const paragraphs = [...item.children].filter((child) => child.classList.contains("md-p"));
    expect(paragraphs).toHaveLength(2);
    expect(paragraphs[0]?.matches(".md-li > .md-p:last-child")).toBe(false);
    expect(paragraphs[1]?.matches(".md-li > .md-p:last-child")).toBe(true);

    expect(style(rule(".md-p"), "margin")).toBe("0 0 10px");
    expect(style(rule(".md-li > .md-p:last-child"), "margin-bottom")).toBe("0");
  });

  it("renders footnote definitions at the bottom of the Message", () => {
    const screen = view("Body[^1].\n\n[^1]: The note.");
    const markdown = screen.container.querySelector(".chat__text--markdown");
    const footnotes = screen.container.querySelector(".md-footnotes");
    expect(markdown?.lastElementChild).toBe(footnotes);
    expect(screen.container.querySelector(".md-p .md-footnote")?.textContent).toBe("[1]");
    expect(footnotes?.textContent).toContain("The note.");
    expect(style(rule(".md-footnotes"), "border-top")).toBe("1px solid var(--line)");
    expect(style(rule(".md-footnote-item"), "display")).toBe("grid");
  });

  it("opens only the existing external-link policy", () => {
    const screen = view(
      "[safe](https://example.com/a) [local](http://localhost:7337/x) [hidden](javascript:alert(1)) [plain](http://example.com/x)",
    );
    const links = [...screen.container.querySelectorAll("a")];
    expect(links.map((link) => link.getAttribute("href"))).toEqual([
      "https://example.com/a",
      "http://localhost:7337/x",
    ]);
    expect(links.every((link) => link.target === "_blank")).toBe(true);
    expect(links.every((link) => link.rel === "noopener noreferrer")).toBe(true);
    expect(screen.container.querySelectorAll(".md-link-refused")).toHaveLength(2);
  });

  it("resolves a reference link through the same policy", () => {
    const screen = view("[site][ref]\n\n[ref]: https://example.com/x");
    const link = screen.container.querySelector<HTMLAnchorElement>("a");
    expect(link?.href).toBe("https://example.com/x");
    expect(link?.target).toBe("_blank");
  });

  it("keeps raw HTML and images out of the DOM", () => {
    const screen = view(`<img src=x onerror=alert(1)>\n\n![tracker](https://example.com/x.png)`);
    expect(screen.container.querySelector("img")).toBeNull();
    expect(screen.container.querySelector(".md-raw")?.textContent).toContain("onerror");
    expect(screen.container.querySelector(".md-image-alt")?.textContent).toBe("tracker");
  });

  it("renders task lists as read-only controls", () => {
    const screen = view("- [x] done\n- [ ] pending");
    const boxes = [...screen.container.querySelectorAll<HTMLInputElement>(".md-task-box")];
    expect(boxes).toHaveLength(2);
    expect(boxes[0]?.checked).toBe(true);
    expect(boxes[1]?.checked).toBe(false);
    expect(boxes.every((box) => box.disabled)).toBe(true);
    expect(boxes[0]?.getAttribute("aria-label")).toBe("done");
    expect(boxes[1]?.getAttribute("aria-label")).toBe("pending");
  });

  it("renders indented code as a fenced block", () => {
    const screen = view("    echo hi");
    expect(screen.container.querySelector(".md-code")?.textContent).toContain("echo hi");
  });

  it("copies a code block and reports success", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const screen = view("```js\nconsole.log(1)\n```");
    const button = screen.container.querySelector<HTMLButtonElement>(".md-code__copy");
    if (!button) throw new Error("no copy control");
    fireEvent.click(button);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("console.log(1)"));
    await waitFor(() => expect(button.dataset.state).toBe("copied"));
    await waitFor(() => expect(button.getAttribute("aria-label")).toBe("Copied"));
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    expect(style(rule('.md-code__copy[data-state="copied"]'), "color")).toBe("var(--success)");
    Reflect.deleteProperty(navigator, "clipboard");
  });

  it("reports a refused clipboard and leaves the code selectable", async () => {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
    });
    const screen = view("```js\nconsole.log(1)\n```");
    const button = screen.container.querySelector<HTMLButtonElement>(".md-code__copy");
    if (!button) throw new Error("no copy control");
    fireEvent.click(button);
    await waitFor(() => expect(button.dataset.state).toBe("failed"));
    await waitFor(() =>
      expect(screen.container.querySelector(".md-sr")?.textContent).toContain(
        "could not be copied",
      ),
    );
    expect(button.getAttribute("aria-label")).toBe(
      "Code could not be copied. Select it and copy it yourself.",
    );
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-alert");
    expect(style(rule('.md-code__copy[data-state="failed"]'), "color")).toBe("var(--danger)");
    Reflect.deleteProperty(navigator, "clipboard");
  });

  it("falls back to literal text beyond the renderer's bounds", () => {
    const screen = view("x".repeat(MARKDOWN_TEXT_LIMIT + 1));
    expect(screen.container.querySelector(".chat__text--markdown")).toBeNull();
    expect(screen.container.querySelector(".chat__text")?.textContent).toHaveLength(
      MARKDOWN_TEXT_LIMIT + 1,
    );
  });

  it("falls back when nesting exceeds the renderer's depth", () => {
    const screen = view(`${"> ".repeat(60)}deep`);
    expect(screen.container.querySelector(".chat__text--markdown")).toBeNull();
    expect(screen.container.querySelector(".chat__text")?.textContent).toContain("deep");
  });
});
