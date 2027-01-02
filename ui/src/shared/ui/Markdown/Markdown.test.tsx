import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setTheme } from "@/shared/lib/interaction";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { domRect } from "@/test/readingLayout";
import Markdown from "./Markdown";
import { MARKDOWN_TEXT_LIMIT } from "./parse";

const parseCalls = vi.hoisted(() => ({ count: 0 }));

vi.mock("./parse", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./parse")>();
  return {
    ...actual,
    parseMarkdown: (text: string) => {
      parseCalls.count += 1;
      return actual.parseMarkdown(text);
    },
  };
});

beforeEach(() => {
  parseCalls.count = 0;
});

afterEach(() => {
  resetTooltipModality();
  cleanup();
  setTheme("light");
  Reflect.deleteProperty(navigator, "clipboard");
});

function view(text: string) {
  return render(() => <Markdown text={text} />);
}

function decodeDiagramSrc(src: string): string {
  const prefix = "data:image/svg+xml;charset=utf-8,";
  expect(src.startsWith(prefix)).toBe(true);
  return decodeURIComponent(src.slice(prefix.length));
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

  it("keeps the parsed tree and DOM while its parent re-reads the same text", () => {
    const [text, setText] = createSignal("**same** text\n\n- item");
    const [tick, setTick] = createSignal(0);
    const screen = render(() => (
      <Markdown
        text={(() => {
          tick();
          return text();
        })()}
      />
    ));
    const strong = screen.container.querySelector(".chat__text--markdown strong");
    const item = screen.container.querySelector(".chat__text--markdown li");
    const parsedAtMount = parseCalls.count;
    expect(parsedAtMount).toBeGreaterThan(0);
    expect(strong?.textContent).toBe("same");

    flush(() => setTick(1));
    flush(() => setTick(2));
    expect(parseCalls.count).toBe(parsedAtMount);
    expect(screen.container.querySelector(".chat__text--markdown strong")).toBe(strong);
    expect(screen.container.querySelector(".chat__text--markdown li")).toBe(item);

    flush(() => setText("**next** text\n\n- item"));
    expect(parseCalls.count).toBe(parsedAtMount + 1);
    const next = screen.container.querySelector(".chat__text--markdown strong");
    expect(next).not.toBe(strong);
    expect(next?.textContent).toBe("next");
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

  it("marks web links with a quiet globe without changing their text and leaves mailto bare", () => {
    const screen = view(
      "[safe](https://example.com/a) [local](http://localhost:7337/x) [mail](mailto:team@example.com)",
    );
    const links = [...screen.container.querySelectorAll<HTMLAnchorElement>("a.md-link")];
    expect(links.map((link) => link.textContent)).toEqual(["safe", "local", "mail"]);
    expect(links.every((link) => link.getAttribute("title") === null)).toBe(true);
    const globeHref = (link: HTMLAnchorElement | undefined) =>
      link?.querySelector("use")?.getAttribute("href") ?? null;
    expect(globeHref(links[0])).toBe("/sprite.svg#i-globe");
    expect(globeHref(links[1])).toBe("/sprite.svg#i-globe");
    expect(links[0]?.querySelector(".md-link__icon")?.getAttribute("aria-hidden")).toBe("true");
    expect(globeHref(links[2])).toBeNull();
    expect(links[2]?.querySelector("svg")).toBeNull();
  });

  it("reveals a web link's destination through the shared tooltip on keyboard focus", () => {
    const screen = view("[site](https://example.com/a)");
    const link = screen.container.querySelector<HTMLAnchorElement>("a.md-link");
    if (!link) throw new Error("missing link");
    fireEvent.keyDown(document, { key: "Tab" });
    link.focus();
    flush();
    const tooltip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(tooltip?.textContent).toBe("https://example.com/a");
    expect(link.getAttribute("aria-describedby")).toBe(tooltip?.id);
    fireEvent.blur(link);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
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

  it("places the code block copy tooltip above the code when it fits", async () => {
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue(domRect(0, 40));
    try {
      const screen = view("```js\nconsole.log(1)\n```");
      const button = screen.getByRole("button", { name: "Copy code" });
      button.getBoundingClientRect = () => domRect(160, 28);
      fireEvent.keyDown(document, { key: "Tab" });
      button.focus();
      flush();
      await waitFor(() => {
        const panel = document.querySelector('[role="tooltip"]')?.parentElement;
        expect(panel?.style.top).toBe("114px");
      });
    } finally {
      rectSpy.mockRestore();
    }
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

  it("styles diff and patch code blocks semantically and copies the exact raw diff", async () => {
    const rawDiff = [
      "diff --git a/src/app.ts b/src/app.ts",
      "index 1111111..2222222 100644",
      "--- a/src/app.ts",
      "+++ b/src/app.ts",
      "@@ -1,3 +1,3 @@",
      " const keep = 1;",
      "-const oldValue = 2;",
      "+const newValue = 3;",
      "----",
      "+++x",
    ].join("\n");

    for (const lang of ["diff", "DIFF", "patch"]) {
      cleanup();
      const writeText = vi.fn().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });

      const screen = view(`\`\`\`${lang}\n${rawDiff}\n\`\`\``);
      const block = screen.container.querySelector(".md-code");
      expect(block?.classList.contains("md-code--diff")).toBe(true);
      expect(screen.container.querySelector(".md-code pre")?.getAttribute("tabindex")).toBe("0");

      const lines = [...screen.container.querySelectorAll(".md-diff-line")];
      expect(lines.map((line) => line.textContent)).toEqual(rawDiff.split("\n"));
      expect(lines[0]?.className).toBe("md-diff-line md-diff-line--meta");
      expect(lines[1]?.className).toBe("md-diff-line md-diff-line--meta");
      expect(lines[2]?.className).toBe("md-diff-line md-diff-line--meta");
      expect(lines[3]?.className).toBe("md-diff-line md-diff-line--meta");
      expect(lines[4]?.className).toBe("md-diff-line md-diff-line--hunk");
      expect(lines[5]?.className).toBe("md-diff-line");
      expect(lines[6]?.className).toBe("md-diff-line md-diff-line--remove");
      expect(lines[7]?.className).toBe("md-diff-line md-diff-line--add");
      expect(lines[8]?.className).toBe("md-diff-line md-diff-line--remove");
      expect(lines[9]?.className).toBe("md-diff-line md-diff-line--add");

      const button = screen.container.querySelector<HTMLButtonElement>(".md-code__copy");
      if (!button) throw new Error("no copy control");
      fireEvent.click(button);
      await waitFor(() => expect(writeText).toHaveBeenCalledWith(rawDiff));
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("leaves ordinary code block languages untouched", () => {
    for (const lang of ["ts", "rust"]) {
      cleanup();
      const code = "+added\n-removed\n@@ hunk @@";
      const screen = view(`\`\`\`${lang}\n${code}\n\`\`\``);
      const block = screen.container.querySelector(".md-code");
      expect(block?.classList.contains("md-code--diff")).toBe(false);
      expect(screen.container.querySelector(".md-diff-line")).toBeNull();
      expect(screen.container.querySelector(".md-code pre code")?.textContent).toBe(code);
    }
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

  it("renders a fenced mermaid diagram as a sanitized SVG image, toggles source, and follows theme", async () => {
    const screen = view(
      "```mermaid\ngraph LR\n  A[Send data: JSON] --> B[Set online = true]\n  style A fill:url('https://evil.example/a)b')\n```",
    );

    const img = await waitFor(() => {
      const node = screen.container.querySelector<HTMLImageElement>(
        '.md-visual[data-visual="mermaid"] .md-visual__img',
      );
      expect(node).toBeTruthy();
      return node as HTMLImageElement;
    });

    const lightSrc = img.getAttribute("src") ?? "";
    expect(lightSrc.startsWith("data:image/svg+xml;charset=utf-8,")).toBe(true);
    expect(img.getAttribute("alt")).toBe("");
    const decodedLight = decodeURIComponent(
      lightSrc.slice("data:image/svg+xml;charset=utf-8,".length),
    );
    expect(decodedLight).not.toContain("fonts.googleapis.com");
    expect(decodedLight).not.toContain("display=swap");
    expect(decodedLight).not.toContain("500;600");
    expect(decodedLight).not.toContain("evil.example");
    expect(decodedLight).not.toContain("<script");
    expect(decodedLight).toContain("Send data: JSON");
    expect(decodedLight).toContain("Set online = true");

    // Toggle to source view and back while keeping the stage mounted and updating aria-pressed.
    const toggle = screen.container.querySelector<HTMLButtonElement>(".md-visual__toggle");
    const stage = screen.container.querySelector<HTMLElement>(".md-visual__stage");
    const title = screen.container.querySelector<HTMLElement>(".md-visual__title");
    if (!toggle || !stage || !title) throw new Error("missing visual chrome");
    expect(stage.getAttribute("aria-labelledby")).toBe(title.id);
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(toggle);
    await waitFor(() => expect(stage.hidden).toBe(true));
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    expect(screen.container.querySelector(".md-visual__source")?.textContent).toContain(
      "A[Send data: JSON] --> B[Set online = true]",
    );
    fireEvent.click(toggle);
    await waitFor(() => expect(stage.hidden).toBe(false));
    expect(toggle.getAttribute("aria-pressed")).toBe("false");

    // Refused clipboard while viewing visual reveals the selectable source fallback.
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
    });
    const copy = screen.container.querySelector<HTMLButtonElement>(".md-code__copy");
    if (!copy) throw new Error("missing copy control");
    fireEvent.click(copy);
    await waitFor(() => expect(stage.hidden).toBe(true));
    expect(screen.container.querySelector(".md-visual__source")).toBeTruthy();
    fireEvent.click(toggle);
    await waitFor(() => expect(stage.hidden).toBe(false));
    Reflect.deleteProperty(navigator, "clipboard");

    // Switching theme updates the diagram colors in place.
    setTheme("dark");
    await waitFor(() => {
      const nextImg = screen.container.querySelector<HTMLImageElement>(".md-visual__img");
      expect(nextImg?.getAttribute("src")).not.toBe(lightSrc);
    });
  });

  it("falls back to a code block for unsupported or malformed mermaid fences", async () => {
    const screen = view(
      "```mermaid\ngantt\n  title Roadmap\n  section A\n  Task :a1, 2026-01-01, 5d\n```",
    );
    // Drain reactive effects and microtasks to confirm fallback stays a code block.
    flush();
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.container.querySelector(".md-visual")).toBeNull();
    expect(screen.container.querySelector(".md-code")?.textContent).toContain("title Roadmap");
  });

  it("offers the same diagram expansion from the image surface and the expand button", async () => {
    const onExpand = vi.fn();
    const screen = render(() => (
      <Markdown
        text={"```mermaid\ngraph LR\n  A[Start] --> B[Done]\n```"}
        onExpandDiagram={onExpand}
      />
    ));
    await waitFor(() => expect(screen.container.querySelector("img")).toBeTruthy());
    const expandButtons = screen.getAllByRole("button", { name: "View diagram larger" });
    expect(expandButtons).toHaveLength(2);
    const image = screen.container.querySelector<HTMLImageElement>("img");
    flush(() => fireEvent.click(expandButtons[0]!));
    flush(() => fireEvent.click(expandButtons[1]!));
    expect(onExpand).toHaveBeenCalledTimes(2);
    expect(onExpand.mock.calls[0]?.[0]).toMatchObject({
      src: image?.getAttribute("src"),
      title: "Diagram",
    });
    expect(onExpand.mock.calls[0]?.[0].width).toBeGreaterThan(0);
    expect(onExpand.mock.calls[0]?.[0].height).toBeGreaterThan(0);
  });

  it("renders a fenced vega-lite spec via AST interpreter into SVG, lifts title, and toggles source", async () => {
    const spec = JSON.stringify({
      title: "Monthly Revenue",
      data: {
        values: [
          { month: "Jan", revenue: 120 },
          { month: "Feb", revenue: 185 },
          { month: "Mar", revenue: 210 },
        ],
      },
      mark: "bar",
      encoding: {
        x: { field: "month", type: "nominal" },
        y: { field: "revenue", type: "quantitative" },
      },
    });
    const screen = view(`\`\`\`vega-lite\n${spec}\n\`\`\``);

    const svg = await waitFor(() => {
      const node = screen.container.querySelector<SVGSVGElement>(
        '.md-visual[data-visual="vega-lite"] .md-visual__chart svg',
      );
      expect(node).toBeTruthy();
      expect(node?.querySelectorAll("path, rect").length).toBeGreaterThan(0);
      return node as SVGSVGElement;
    });

    expect(screen.container.querySelector(".md-visual__title")?.textContent).toBe(
      "Monthly Revenue",
    );
    expect(svg.querySelectorAll("path, rect").length).toBeGreaterThan(0);

    const toggle = screen.container.querySelector<HTMLButtonElement>(".md-visual__toggle");
    if (!toggle) throw new Error("missing toggle");
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(screen.container.querySelector(".md-visual__source")?.textContent).toContain(
        "Monthly Revenue",
      ),
    );
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(screen.container.querySelector<HTMLElement>(".md-visual__stage")?.hidden).toBe(false),
    );

    // Rapid theme flips must not let an earlier canceled mount wipe out the active SVG.
    setTheme("dark");
    setTheme("light");
    setTheme("dark");
    await waitFor(() => {
      const darkSvg = screen.container.querySelector<SVGSVGElement>(".md-visual__chart svg");
      expect(darkSvg?.innerHTML).toContain("#f5f5f5");
      expect(screen.container.querySelectorAll(".md-visual__chart svg")).toHaveLength(1);
    });
  });

  it("offers vega-lite expansion with a fresh opaque SVG data URI and hides it without a viewer", async () => {
    const spec = JSON.stringify({
      title: "Monthly Revenue",
      data: {
        values: [
          { month: "Jan", revenue: 120 },
          { month: "Feb", revenue: 185 },
        ],
      },
      mark: "bar",
      encoding: {
        x: { field: "month", type: "nominal" },
        y: { field: "revenue", type: "quantitative" },
      },
    });
    const text = `\`\`\`vega-lite\n${spec}\n\`\`\``;

    const withoutViewer = view(text);
    await waitFor(() =>
      expect(withoutViewer.container.querySelector("svg[width][height]")).toBeTruthy(),
    );
    expect(withoutViewer.queryByRole("button", { name: "View diagram larger" })).toBeNull();

    const onExpand = vi.fn();
    const screen = render(() => <Markdown text={text} onExpandDiagram={onExpand} />);
    await waitFor(() => expect(screen.container.querySelector("svg[width][height]")).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 0));
    const buttons = screen.getAllByRole("button", { name: "View diagram larger" });
    expect(buttons).toHaveLength(2);
    const expand = buttons[0];
    if (!expand) throw new Error("missing expand button");
    const liveSvg = screen.container.querySelector<SVGSVGElement>("svg[width][height]");
    if (!liveSvg) throw new Error("missing live svg");
    const liveBefore = liveSvg.outerHTML;
    flush(() => fireEvent.click(expand));
    expect(onExpand).toHaveBeenCalledTimes(1);
    const diagram = onExpand.mock.calls[0]?.[0];
    expect(diagram).toMatchObject({ title: "Monthly Revenue" });
    expect(diagram.src.startsWith("data:image/svg+xml;charset=utf-8,")).toBe(true);
    const decodedLight = decodeDiagramSrc(diagram.src);
    expect(decodedLight).toContain("<svg");
    expect(decodedLight).toContain('fill="#ffffff"');
    expect(liveSvg.outerHTML).toBe(liveBefore);
    expect(diagram.width).toBeGreaterThan(0);
    expect(diagram.height).toBeGreaterThan(0);

    // Theme changes re-serialize the latest SVG with the dark surface rather
    // than a cached string.
    setTheme("dark");
    await waitFor(() => {
      const svg = screen.container.querySelector("svg[width][height]");
      expect(svg?.innerHTML).toContain("#f5f5f5");
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const darkExpand = screen.getAllByRole("button", { name: "View diagram larger" })[1];
    if (!darkExpand) throw new Error("missing expand button");
    flush(() => fireEvent.click(darkExpand));
    expect(onExpand).toHaveBeenCalledTimes(2);
    const decodedDark = decodeDiagramSrc(onExpand.mock.calls[1]?.[0].src);
    expect(decodedDark).toContain("#f5f5f5");
    expect(decodedDark).toContain('fill="#1a1a1a"');
  });

  it("serializes vega-lite expansion as XML so non-breaking spaces stay valid SVG", async () => {
    const spec = JSON.stringify({
      title: "Monthly Revenue",
      data: {
        values: [
          { month: "Jan", revenue: 120 },
          { month: "Feb", revenue: 185 },
        ],
      },
      mark: "bar",
      encoding: {
        x: { field: "month", type: "nominal" },
        y: { field: "revenue", type: "quantitative" },
      },
    });
    const onExpand = vi.fn();
    const screen = render(() => (
      <Markdown text={`\`\`\`vega-lite\n${spec}\n\`\`\``} onExpandDiagram={onExpand} />
    ));
    const svg = await waitFor(() => {
      const node = screen.container.querySelector<SVGSVGElement>("svg[width][height]");
      expect(node).toBeTruthy();
      return node as SVGSVGElement;
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const label = document.createElementNS("http://www.w3.org/2000/svg", "text");
    label.textContent = "100\u00a0ms";
    svg.appendChild(label);
    const expand = screen.getAllByRole("button", { name: "View diagram larger" })[0];
    if (!expand) throw new Error("missing expand button");
    flush(() => fireEvent.click(expand));
    expect(onExpand).toHaveBeenCalledTimes(1);
    const decoded = decodeDiagramSrc(onExpand.mock.calls[0]?.[0].src);
    expect(decoded).not.toContain("&nbsp;");
    expect(decoded.includes("\u00a0") || decoded.includes("&#160;")).toBe(true);
    expect(decoded).toContain("100");
  });

  it("drives touch tooltips on coarse pointers without swallowing stage taps or sticking open", async () => {
    const previousMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({
        matches: query === "(pointer: coarse)",
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }),
    });
    try {
      const spec = JSON.stringify({
        data: {
          values: [
            { month: "Jan", revenue: 120 },
            { month: "Feb", revenue: 185 },
          ],
        },
        mark: "bar",
        encoding: {
          x: { field: "month", type: "nominal" },
          y: { field: "revenue", type: "quantitative" },
        },
      });
      const onExpand = vi.fn();
      const screen = render(() => (
        <Markdown text={`\`\`\`vega-lite\n${spec}\n\`\`\``} onExpandDiagram={onExpand} />
      ));
      const svg = await waitFor(() => {
        const node = screen.container.querySelector<SVGSVGElement>("svg[width][height]");
        expect(node).toBeTruthy();
        return node as SVGSVGElement;
      });
      const chart = svg.parentElement?.parentElement;
      if (!chart) throw new Error("missing chart");
      await new Promise((resolve) => setTimeout(resolve, 0));
      await waitFor(() => {
        expect(
          [...svg.querySelectorAll<SVGElement>("path, rect")].some(
            (el) =>
              (el as SVGElement & { __data__?: { tooltip?: unknown } }).__data__?.tooltip != null,
          ),
        ).toBe(true);
      });
      const marks = [...svg.querySelectorAll<SVGElement>("path, rect")].filter((el) => {
        const item = (el as SVGElement & { __data__?: { tooltip?: unknown } }).__data__;
        return item?.tooltip != null;
      });
      const mark = marks[0];
      if (!mark) throw new Error("missing tooltip mark");

      // A blank tap with no open tooltip falls through to the stage expand button.
      fireEvent.click(chart);
      expect(onExpand).toHaveBeenCalledTimes(1);

      // Tapping a mark opens the tooltip without triggering the stage expand.
      fireEvent.click(mark, { clientX: 20, clientY: 20 });
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeTruthy());
      expect(onExpand).toHaveBeenCalledTimes(1);
      expect(screen.container.querySelector('[role="tooltip"]')?.textContent).toContain("Jan");

      // A second tap on the same point closes it.
      fireEvent.click(mark, { clientX: 20, clientY: 20 });
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeNull());

      // Reopen, then a Vega mouseout resets the active tap so one tap reopens.
      fireEvent.click(mark, { clientX: 20, clientY: 20 });
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeTruthy());
      fireEvent.mouseOut(mark);
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeNull());
      fireEvent.click(mark, { clientX: 20, clientY: 20 });
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeTruthy());
      // Another point on the same element stays open instead of toggling closed
      // (line and area marks share one <path> for all data points).
      fireEvent.click(mark, { clientX: 80, clientY: 80 });
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeTruthy());

      // A pointerdown outside the chart dismisses the tooltip.
      fireEvent.pointerDown(document.body);
      await waitFor(() => expect(screen.container.querySelector('[role="tooltip"]')).toBeNull());
    } finally {
      if (previousMatchMedia) Object.defineProperty(window, "matchMedia", previousMatchMedia);
      else Reflect.deleteProperty(window, "matchMedia");
    }
  });

  it("falls back to a code block when a vega-lite fence is malformed, requests an external URL, or attempts DOM binding", () => {
    const blocked = view(
      '```vega-lite\n{"data":{"url":"https://evil.example/data.json"},"mark":"bar"}\n```',
    );
    expect(blocked.container.querySelector(".md-visual")).toBeNull();
    expect(blocked.container.querySelector(".md-code")?.textContent).toContain("evil.example");

    const bindAttempt = view(
      '```vega-lite\n{"data":{"values":[{"a":1,"b":2}]},"params":[{"name":"p","bind":{"input":"text","element":"body"}}],"mark":"bar"}\n```',
    );
    expect(bindAttempt.container.querySelector(".md-visual")).toBeNull();
    expect(bindAttempt.container.querySelector(".md-code")).toBeTruthy();

    const invalid = view("```vegalite\n{not valid json\n```");
    expect(invalid.container.querySelector(".md-visual")).toBeNull();
    expect(invalid.container.querySelector(".md-code")?.textContent).toContain("{not valid json");
  });
});
