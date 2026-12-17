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
    expect(spaces).toBe(desktop);
    for (const directive of [
      "default-src 'self'",
      "script-src 'self'",
      "style-src 'self'",
      "img-src 'self' data:",
      "connect-src 'none'",
      "object-src 'none'",
      "base-uri 'none'",
      "form-action 'none'",
    ]) {
      expect(desktop, directive).toContain(directive);
    }
  });

  it("mirrors the Control Plane's security header in the Console policy", () => {
    const consoleCsp = cspContent(read("console.html"));
    expect(consoleCsp).not.toBeNull();
    for (const directive of [
      "default-src 'self'",
      "script-src 'self'",
      "style-src 'self' 'unsafe-inline'",
      "font-src 'self'",
      "img-src 'self' data:",
      "connect-src 'self'",
      "object-src 'none'",
      "base-uri 'none'",
      "form-action 'self'",
      "manifest-src 'self'",
      "worker-src 'none'",
    ]) {
      expect(consoleCsp, directive).toContain(directive);
    }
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
