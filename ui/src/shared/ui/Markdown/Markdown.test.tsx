import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import Markdown from "./Markdown";
import { MARKDOWN_TEXT_LIMIT } from "./parse";

afterEach(cleanup);

function view(text: string) {
  return render(() => <Markdown text={text} />);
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

  it("renders footnote definitions at the bottom of the Message", () => {
    const screen = view("Body[^1].\n\n[^1]: The note.");
    const markdown = screen.container.querySelector(".chat__text--markdown");
    const footnotes = screen.container.querySelector(".md-footnotes");
    expect(markdown?.lastElementChild).toBe(footnotes);
    expect(screen.container.querySelector(".md-p .md-footnote")?.textContent).toBe("[1]");
    expect(footnotes?.textContent).toContain("The note.");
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
      expect(screen.container.querySelector(".md-code .sr-only")?.textContent).toContain(
        "could not be copied",
      ),
    );
    expect(button.getAttribute("aria-label")).toBe(
      "Code could not be copied. Select it and copy it yourself.",
    );
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-alert");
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
