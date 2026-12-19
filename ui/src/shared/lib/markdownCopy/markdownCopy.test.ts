import { describe, expect, it } from "vitest";
import { markdownToClipboard } from "./markdownCopy";

describe("markdownToClipboard", () => {
  it("keeps semantic rich tags while stripping Markdown markers from plain text", () => {
    const source = [
      "# Title",
      "",
      "Some **bold** and *em* with `code`.",
      "",
      "- one",
      "- two",
      "",
      "> quote",
      "",
      "```js",
      "const x = 1;",
      "```",
      "",
      "[Neha](https://example.com)",
      "",
      "| A | B |",
      "| - | - |",
      "| 1 | 2 |",
    ].join("\n");
    const { html, plain } = markdownToClipboard(source);

    expect(html).toContain("<h1>Title</h1>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<em>em</em>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain("<ul><li>one</li><li>two</li></ul>");
    expect(html).toContain("<blockquote>");
    expect(html).toContain("<pre><code>const x = 1;</code></pre>");
    expect(html).toContain('<a href="https://example.com/">Neha</a>');
    expect(html).toContain("<table>");
    expect(html).toContain("<th>A</th>");

    expect(plain).toContain("Title");
    expect(plain).toContain("Some bold and em with code.");
    expect(plain).toContain("- one");
    expect(plain).toContain("- two");
    expect(plain).toContain("> quote");
    expect(plain).toContain("const x = 1;");
    expect(plain).toContain("Neha (https://example.com/)");
    expect(plain).toContain("A | B");
    expect(plain).not.toContain("#");
    expect(plain).not.toContain("**");
    expect(plain).not.toContain("`");
  });

  it("escapes raw HTML and refuses dangerous links", () => {
    const { html, plain } = markdownToClipboard(
      '<script>alert("x")</script>\n\n[click](javascript:alert(1)) and [safe](https://example.com)',
    );

    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;");
    expect(html).not.toContain("javascript:");
    expect(html).toContain('<a href="https://example.com/">safe</a>');
    expect(plain).toContain("click");
    expect(plain).not.toContain("javascript:");
    expect(plain).toContain("safe (https://example.com/)");
  });

  it("escapes inline HTML without nesting a paragraph inside its Message", () => {
    const { html, plain } = markdownToClipboard(
      'before <span data-kind="note">raw & text</span> after',
    );

    expect(html).toBe(
      "<p>before &lt;span data-kind=&quot;note&quot;&gt;raw &amp; text&lt;/span&gt; after</p>",
    );
    expect(plain).toBe('before <span data-kind="note">raw & text</span> after');
  });

  it("keeps a heading and nested list readable without source syntax", () => {
    const { html, plain } = markdownToClipboard(
      "## Next steps\n\n1. First\n2. Second\n   - nested",
    );
    expect(html).toContain("<h2>Next steps</h2>");
    expect(html).toContain("<ol>");
    expect(plain).toContain("Next steps");
    expect(plain).toContain("1. First");
    expect(plain).toContain("- nested");
    expect(plain).not.toContain("##");
  });
});
