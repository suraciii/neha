import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

// The package runs its checks from `ui/`.
const ui = process.cwd();

function uiFile(...parts: string[]): string {
  return resolve(ui, ...parts);
}

function assetPath(src: string): string {
  const url = new URL(src, "https://neha.invalid");
  expect(url.origin).toBe("https://neha.invalid");
  return decodeURIComponent(url.pathname).replace(/^\/+/, "");
}

describe("the installed client", () => {
  it("declares the shell and every icon it installs", () => {
    const manifest = JSON.parse(readFileSync(uiFile("public", "manifest.webmanifest"), "utf8")) as {
      name: string;
      short_name: string;
      start_url: string;
      scope: string;
      display: string;
      icons: { src: string; sizes: string; type: string; purpose: string }[];
    };

    expect(manifest.name).toBe("Neha");
    expect(manifest.short_name).toBe("Neha");
    expect(manifest.start_url).toBe("/");
    expect(manifest.scope).toBe("/");
    expect(manifest.display).toBe("standalone");
    expect(manifest.icons).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ sizes: "192x192", purpose: "any" }),
        expect.objectContaining({ sizes: "512x512", purpose: "any" }),
        expect.objectContaining({ sizes: "512x512", purpose: "maskable" }),
        expect.objectContaining({ sizes: "512x512", purpose: "monochrome" }),
      ]),
    );
    for (const icon of manifest.icons) {
      expect(icon.type).toBe("image/png");
      expect(existsSync(uiFile("public", assetPath(icon.src))), icon.src).toBe(true);
    }

    // iOS does not read the manifest; its home-screen icon is a separate link.
    const html = readFileSync(uiFile("index.html"), "utf8");
    const appleTouch = html.match(/<link\b[^>]*\brel="apple-touch-icon"[^>]*\bhref="([^"]+)"/);
    const appleTouchHref = appleTouch?.[1];
    if (!appleTouchHref) throw new Error("index.html declares an apple-touch-icon href");
    expect(existsSync(uiFile("public", assetPath(appleTouchHref)))).toBe(true);
  });
});
