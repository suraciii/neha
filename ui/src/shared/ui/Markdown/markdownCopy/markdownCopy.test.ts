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

  it("drops an internal entity link's URI in both forms and keeps only its readable title", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const { html, plain } = markdownToClipboard(
      `[Group 页面简化](neha:thread/${id}) and [**Bold** alias](neha:page/${id})`,
    );
    expect(html).toContain("Group 页面简化");
    expect(html).toContain("Bold alias");
    expect(html).not.toContain("<a");
    expect(html).not.toContain("neha:");
    expect(plain).toBe("Group 页面简化 and Bold alias");
    expect(plain).not.toContain("neha:");
  });

  it("fills an empty or UUID entity link label from the resolver, then the kind word", () => {
    const id = "01a2bb09-4431-7908-9e12-1042f9d10018";
    const source = `[](neha:page/${id}) [${id}](neha:thread/${id})`;
    const defaulted = markdownToClipboard(source);
    expect(defaulted.html).toBe("<p>Page Thread</p>");
    expect(defaulted.plain).toBe("Page Thread");
    expect(defaulted.html).not.toContain("neha:");
    expect(defaulted.plain).not.toContain(id);

    const resolved = markdownToClipboard(source, (kind, target) =>
      kind === "page" && target === id ? "设计稿 v3" : undefined,
    );
    expect(resolved.html).toBe("<p>设计稿 v3 Thread</p>");
    expect(resolved.plain).toBe("设计稿 v3 Thread");
  });

  it("degrades an entity reference link written as a reference definition", () => {
    const id = "01a2bb4c-7710-73a1-8c11-9b04a2c00319";
    const { html, plain } = markdownToClipboard(`[File title][ref]\n\n[ref]: neha:file/${id}`);
    expect(html).toContain("File title");
    expect(html).not.toContain("neha:");
    expect(html).not.toContain("<a");
    expect(plain).toBe("File title");
  });

  it("escapes a readable entity title in the HTML form", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const { html, plain } = markdownToClipboard(`[A & B < C](neha:thread/${id})`);
    expect(html).toBe("<p>A &amp; B &lt; C</p>");
    expect(plain).toBe("A & B < C");
  });

  it("never copies a neha URI as an entity link label", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const { html, plain } = markdownToClipboard(
      `[neha:thread/${id}](neha:thread/${id}) [NEHA:page/${id}](neha:page/${id})`,
    );
    expect(html).toBe("<p>Thread Page</p>");
    expect(plain).toBe("Thread Page");
    expect(plain.toLowerCase()).not.toContain("neha:");
  });

  it("resolves bare neha entity URIs in copied prose without leaving a half prefix", () => {
    const thread = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const page = "01a2bb11-90c4-7120-a118-50e1c9a00002";
    const source = `See neha:thread/${thread} and neha:page/${page}.`;
    const resolved = markdownToClipboard(source, (kind, target) =>
      kind === "thread" && target === thread ? "Live title" : undefined,
    );
    expect(resolved.html).toBe("<p>See Live title and Page.</p>");
    expect(resolved.plain).toBe("See Live title and Page.");
    expect(resolved.html).not.toContain("neha:");
    expect(resolved.plain).not.toContain("neha:");

    const fallback = markdownToClipboard(`neha:thread/${thread}`);
    expect(fallback.html).toBe("<p>Thread</p>");
    expect(fallback.plain).toBe("Thread");
    expect(fallback.plain).not.toContain("neha:thread/");
  });

  it("scrubs internal neha and unsafe URIs from images while keeping safe image URLs", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";

    const bareFile = markdownToClipboard(`![](neha:file/${id})`);
    expect(bareFile.html).toBe("<p>File</p>");
    expect(bareFile.plain).toBe("File");

    const resolvedFile = markdownToClipboard(`![](neha:file/${id})`, (kind, target) =>
      kind === "file" && target === id ? "architecture.png" : undefined,
    );
    expect(resolvedFile.html).toBe("<p>architecture.png</p>");
    expect(resolvedFile.plain).toBe("architecture.png");

    const labeledFile = markdownToClipboard(`![diagram](neha:file/${id})`);
    expect(labeledFile.html).toBe("<p>diagram</p>");
    expect(labeledFile.plain).toBe("diagram");

    const deepLink = markdownToClipboard(`![](neha://file/${id})`);
    expect(deepLink.html).toBe("<p></p>");
    expect(deepLink.plain).toBe("");

    const unsafeJs = markdownToClipboard("![](javascript:alert(1))");
    expect(unsafeJs.html).toBe("<p></p>");
    expect(unsafeJs.plain).toBe("");

    const safeHttps = markdownToClipboard("![](https://example.com/chart.png)");
    expect(safeHttps.html).toBe("<p>https://example.com/chart.png</p>");
    expect(safeHttps.plain).toBe("https://example.com/chart.png");
  });
});

describe("markdownToClipboard bare entity resolution", () => {
  it("replaces a resolved bare UUID with its title and preserves an unresolved one", () => {
    const known = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const unknown = "01a2bb11-90c4-7120-a118-50e1c9a00002";
    const source = `See ${known} and ${unknown} and \`${known}\`.`;
    const { html, plain } = markdownToClipboard(source, undefined, (id) =>
      id === known ? "Design <review>" : undefined,
    );
    expect(plain).toBe(`See Design <review> and ${unknown} and ${known}.`);
    expect(html).toContain("Design &lt;review&gt;");
    expect(html).toContain(unknown);
    expect(html).toContain(`<code>${known}</code>`);
  });

  it("prefers the live resolver title over an author alias when known", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const { html, plain } = markdownToClipboard(`[Old alias](neha:thread/${id})`, (kind, target) =>
      kind === "thread" && target === id ? "Live title" : undefined,
    );
    expect(html).toBe("<p>Live title</p>");
    expect(plain).toBe("Live title");
  });

  it("caps bare UUIDv7 resolution at sixteen across the whole Message", () => {
    const ids = Array.from(
      { length: 40 },
      (_, index) => `0190a5b0-1234-7abc-8def-${(index + 1).toString(16).padStart(12, "0")}`,
    );
    const source = ids.map((id, index) => `Line ${index + 1} ${id}`).join("\n\n");
    const seen: string[] = [];
    const { html, plain } = markdownToClipboard(source, undefined, (id) => {
      seen.push(id);
      return `Title ${seen.length}`;
    });
    expect(new Set(seen)).toEqual(new Set(ids.slice(0, 16)));
    expect(plain.match(/Title \d+/g)).toHaveLength(16);
    expect(plain).toContain(ids[16] ?? "");
    expect(html).toContain(ids[39] ?? "");
    expect(html).not.toContain("Title 17");
  });

  it("keeps bare UUIDs inside external link labels literal even when allowed in prose", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const source = [
      `See ${id}.`,
      "",
      `[${id}](https://example.com) and [${id}][ref] and [**${id}**](https://example.com/2)`,
      "",
      "[ref]: https://example.com/ref",
    ].join("\n");
    const { html, plain } = markdownToClipboard(source, undefined, (bare) =>
      bare === id ? "Design" : undefined,
    );

    expect(html).toBe(
      `<p>See Design.</p><p><a href="https://example.com/">${id}</a> and <a href="https://example.com/ref">${id}</a> and <a href="https://example.com/2"><strong>${id}</strong></a></p>`,
    );
    expect(plain).toBe(
      `See Design.\n\n${id} (https://example.com/) and ${id} (https://example.com/ref) and ${id} (https://example.com/2)`,
    );
  });

  it("keeps bare UUIDs inside image alt text literal even when allowed in prose", () => {
    const id = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const { html, plain } = markdownToClipboard(
      `See ${id} and ![${id}](https://example.com/chart.png)`,
      undefined,
      (bare) => (bare === id ? "Design" : undefined),
    );

    expect(html).toBe(`<p>See Design and ${id}</p>`);
    expect(plain).toBe(`See Design and ${id}`);
  });
});
