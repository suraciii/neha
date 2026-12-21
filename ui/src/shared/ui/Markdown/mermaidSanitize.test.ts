import { describe, expect, it } from "vitest";
import {
  MAX_MERMAID_BYTES,
  MAX_MERMAID_DIM,
  MAX_MERMAID_LINES,
  parseSvgDimensions,
  sanitizeMermaidSvg,
  svgToDataUri,
  validateMermaidSource,
} from "./mermaidSanitize";

describe("mermaidSanitize", () => {
  it("accepts the 5 supported diagram headers and rejects unsupported types, init directives, and bounds", () => {
    expect(validateMermaidSource("  graph TD\n  A --> B  ")).toBe("graph TD\n  A --> B");
    expect(validateMermaidSource("%% comment\nsequenceDiagram\nA->>B: hi")).toContain(
      "sequenceDiagram",
    );
    expect(validateMermaidSource("stateDiagram-v2\n[*] --> Ready")).toContain("stateDiagram-v2");
    expect(validateMermaidSource("classDiagram\nClassA <|-- ClassB")).toContain("classDiagram");
    expect(validateMermaidSource("erDiagram\nUSER ||--o{ ORDER : places")).toContain("erDiagram");

    expect(validateMermaidSource("   \n\t ")).toBeNull();
    expect(validateMermaidSource("graph TD\nA-->B\0")).toBeNull();
    expect(validateMermaidSource("xychart-beta\n  x-axis [a, b]")).toBeNull();
    expect(validateMermaidSource("gantt\n  title Plan")).toBeNull();
    expect(validateMermaidSource("%%{init: {'theme':'base'}}%%\ngraph TD\nA-->B")).toBeNull();
    expect(validateMermaidSource(`graph TD\n${"a".repeat(MAX_MERMAID_BYTES)}`)).toBeNull();
    expect(validateMermaidSource(`graph TD\n${"A-->B\n".repeat(MAX_MERMAID_LINES)}end`)).toBeNull();
    // Block Cartesian `&` edge expansion bombs before ELK layout.
    expect(validateMermaidSource("graph LR\n  a1&a2&a3&a4&a5&a6&a7&a8 --> b1")).toBeNull();
  });

  it("strips all @import forms and quoted/unquoted external url(...) while keeping #refs and legitimate labels", () => {
    const raw = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100">
      <style>
        @import url('https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&amp;display=swap');
        @import "https://evil.example/extra.css";
        text { font-family: 'Inter', system-ui, sans-serif; }
        .mono { font-family: 'JetBrains Mono', monospace; }
      </style>
      <defs><marker id="arrowhead"><path d="M0,0 L4,2 L0,4 Z"/></marker></defs>
      <g data-label="Send data: JSON /* glob \\">
        <path d="M0,0 L100,0" marker-end="url(#arrowhead)" fill="url('https://evil.example/a)b')" />
        <text x="10" y="20">Set online = true; onClick = handler; javascript: note</text>
      </g>
    </svg>`;
    const clean = sanitizeMermaidSvg(raw);
    expect(clean).not.toBeNull();
    expect(clean).not.toContain("@import");
    expect(clean).not.toContain("fonts.googleapis.com");
    expect(clean).not.toContain("display=swap");
    expect(clean).not.toContain("500;600");
    expect(clean).not.toContain("evil.example");
    expect(clean).not.toContain("data-label");
    expect(clean).toContain("url(#arrowhead)");
    expect(clean).toContain('fill="none"');
    expect(clean).toContain('"Neha Sans SC"');
    expect(clean).toContain('"Geist Mono"');
    // Text nodes containing `online = true` or `onClick =` must NOT false-positive.
    expect(clean).toContain("Set online = true; onClick = handler; javascript: note");
  });

  it("structurally rejects active or external tags, event handlers, external hrefs, and obfuscated CSS", () => {
    expect(sanitizeMermaidSvg("<div>not svg</div>")).toBeNull();
    expect(sanitizeMermaidSvg("<svg><script>alert(1)</script></svg>")).toBeNull();
    expect(sanitizeMermaidSvg("<svg><foreignObject><div/></foreignObject></svg>")).toBeNull();
    expect(sanitizeMermaidSvg('<svg><image href="https://evil.example/x.png"/></svg>')).toBeNull();
    expect(
      sanitizeMermaidSvg('<svg><feImage href="https://evil.example/x.png"/></svg>'),
    ).toBeNull();
    expect(sanitizeMermaidSvg('<svg><use href="https://evil.example/x.svg#a"/></svg>')).toBeNull();
    expect(sanitizeMermaidSvg('<svg><a href="javascript:alert(1)"></a></svg>')).toBeNull();
    expect(sanitizeMermaidSvg('<svg onload="alert(1)"></svg>')).toBeNull();
    expect(sanitizeMermaidSvg('<svg/onload="alert(1)"></svg>')).toBeNull();
    expect(
      sanitizeMermaidSvg('<svg><style>@\\69mport url("https://evil.example/a.css");</style></svg>'),
    ).toBeNull();
    expect(
      sanitizeMermaidSvg(
        '<svg xmlns="http://www.w3.org/2000/svg"><style xmlns="http://www.w3.org/1999/xhtml">body{}</style></svg>',
      ),
    ).toBeNull();
  });

  it("extracts bounded positive dimensions and encodes UTF-8 data URIs", () => {
    const svg = '<svg viewBox="0 0 312.4 188.2"><text>中文节点</text></svg>';
    expect(parseSvgDimensions(svg)).toEqual({ width: 313, height: 189 });
    expect(parseSvgDimensions('<svg width="240" height="120"></svg>')).toEqual({
      width: 240,
      height: 120,
    });
    expect(parseSvgDimensions('<svg viewBox="0 0 0 100"></svg>')).toBeNull();
    expect(parseSvgDimensions(`<svg viewBox="0 0 ${MAX_MERMAID_DIM + 1} 100"></svg>`)).toBeNull();

    const uri = svgToDataUri(svg);
    expect(uri.startsWith("data:image/svg+xml;charset=utf-8,")).toBe(true);
    expect(decodeURIComponent(uri.slice("data:image/svg+xml;charset=utf-8,".length))).toBe(svg);
  });
});
