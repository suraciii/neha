// The four HTML entry shells share one viewport contract, and each carries a
// CSP consistent with how it is served: the bundled desktop pages name their
// own strict policy, the Console's meta policy mirrors the Control Plane's
// security header, and the Space shell relies on the Space server's HTTP
// header, which names the origin's websocket endpoint.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const ui = process.cwd();

function read(...parts: string[]): string {
  return readFileSync(resolve(ui, ...parts), "utf8");
}

const VIEWPORT =
  "width=device-width, initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content";

function metaContent(html: string, name: string): string | null {
  const match = html.match(new RegExp(`<meta[^>]*name="${name}"[^>]*content="([^"]+)"[^>]*>`, "i"));
  return match?.[1] ?? null;
}

function cspContent(html: string): string | null {
  const match = html.match(
    /<meta[^>]*http-equiv="Content-Security-Policy"[^>]*content="([^"]+)"[^>]*>/i,
  );
  return match?.[1] ?? null;
}

type Directives = Map<string, string[]>;

// A CSP is a directive set, not a substring: parse every directive and keep
// its sources as a sorted set so a widened source or a repeated directive is
// compared exactly rather than found somewhere inside the string.
function parseCsp(policy: string, label: string): Directives {
  const directives: Directives = new Map();
  for (const raw of policy.split(";")) {
    const tokens = raw.trim().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) continue;
    const name = tokens[0]?.toLowerCase();
    if (!name) continue;
    if (directives.has(name)) throw new Error(`${label}: duplicate CSP directive ${name}`);
    const sources = tokens.slice(1);
    if (sources.includes("'none'") && sources.length > 1) {
      throw new Error(`${label}: 'none' must stand alone in ${name}`);
    }
    directives.set(name, [...sources].sort());
  }
  return directives;
}

function sortedDirectives(directives: Directives): Record<string, string[]> {
  return Object.fromEntries(
    [...directives.entries()].sort(([left], [right]) => left.localeCompare(right)),
  );
}

function expectCsp(policy: string, expected: Directives, label: string): void {
  expect(sortedDirectives(parseCsp(policy, label)), label).toEqual(sortedDirectives(expected));
}

function directives(entries: Record<string, readonly string[]>): Directives {
  return new Map(
    Object.entries(entries).map(([name, sources]) => [name.toLowerCase(), [...sources].sort()]),
  );
}

const DESKTOP_CSP = directives({
  "default-src": ["'self'"],
  "script-src": ["'self'"],
  "style-src": ["'self'"],
  "font-src": ["'self'"],
  "img-src": ["'self'", "data:"],
  "connect-src": ["'none'"],
  "object-src": ["'none'"],
  "base-uri": ["'none'"],
  "form-action": ["'none'"],
});

// The Control Plane's own header, decoded from the Rust string literal, is the
// single authority the Console meta policy mirrors.
function controlPlaneCsp(): string {
  const source = read("..", "crates", "neha-deployment", "src", "runtime", "space_routes.rs");
  const at = source.indexOf('"content-security-policy"');
  if (at < 0) throw new Error("no Control Plane content-security-policy");
  const literal = source.slice(at).match(/HeaderValue::from_static\(\s*("(?:[^"\\]|\\.)*")/s)?.[1];
  if (!literal) throw new Error("no Control Plane CSP literal");
  return JSON.parse(literal.replace(/\\\r?\n\s*/g, "")) as string;
}

describe("the HTML entry shells", () => {
  it("keeps one phone-safe viewport on every entry", () => {
    for (const page of ["index.html", "console.html", "desktop.html", "spaces.html"]) {
      const html = read(page);
      expect(metaContent(html, "viewport"), `${page} viewport`).toBe(VIEWPORT);
    }
  });

  it("gives the bundled desktop pages one strict CSP", () => {
    const desktop = cspContent(read("desktop.html"));
    const spaces = cspContent(read("spaces.html"));
    expect(desktop).not.toBeNull();
    expect(spaces).not.toBeNull();
    expect(spaces).toBe(desktop);
    expectCsp(desktop ?? "", DESKTOP_CSP, "desktop.html");
    expectCsp(spaces ?? "", DESKTOP_CSP, "spaces.html");
  });

  it("mirrors the Control Plane's security header in the Console policy", () => {
    const header = parseCsp(controlPlaneCsp(), "Control Plane header");
    // The Console shell positions popovers and applies Solid's style prop
    // through CSSOM property writes, which CSP does not gate; it never writes
    // an inline style attribute or injects a <style> block. style-src can
    // therefore stay 'self' with no 'unsafe-inline'.
    expect(header.get("style-src")).toEqual(["'self'"]);
    // frame-ancestors is ignored in a meta policy by specification; every
    // other directive must match the header exactly.
    expect(header.get("frame-ancestors")).toEqual(["'none'"]);
    const meta = new Map(header);
    meta.delete("frame-ancestors");
    const consoleCsp = cspContent(read("console.html"));
    expect(consoleCsp).not.toBeNull();
    expect(parseCsp(consoleCsp ?? "", "console.html").get("style-src")).toEqual(["'self'"]);
    expectCsp(consoleCsp ?? "", meta, "console.html");
  });

  it("leaves the Space shell's CSP to the Space security header", () => {
    // The header names the origin's own websocket endpoint, which a static meta
    // policy cannot know; a meta policy here would intersect the header and
    // silently drop that endpoint on older browsers.
    expect(cspContent(read("index.html"))).toBeNull();
    const guard = read("..", "crates", "neha-space", "src", "server", "guard.rs");
    expect(guard).toContain('"content-security-policy"');
    expect(guard).toContain("default-src 'self';");
  });
});
