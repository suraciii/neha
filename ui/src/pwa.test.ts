import { readFileSync } from "node:fs";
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

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function pngHeader(src: string): { width: number; height: number; colorType: number } {
  const file = readFileSync(uiFile("public", assetPath(src)));
  if (!file.subarray(0, 8).equals(PNG_SIGNATURE) || file.toString("latin1", 12, 16) !== "IHDR") {
    throw new Error(`${src} has no PNG IHDR header`);
  }
  return {
    width: file.readUInt32BE(16),
    height: file.readUInt32BE(20),
    colorType: file.readUInt8(25),
  };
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
      const header = pngHeader(icon.src);
      expect(`${header.width}x${header.height}`, icon.src).toBe(icon.sizes);
      // Maskable icons are opaque RGB; transparent any and monochrome ones carry alpha.
      expect(header.colorType, `${icon.src} (${icon.purpose})`).toBe(
        icon.purpose === "maskable" ? 2 : 6,
      );
    }

    // iOS prefers this link over manifest icons for its home-screen icon.
    const html = readFileSync(uiFile("index.html"), "utf8");
    // The Space server rewrites these two static entries with the signed-in
    // Space's name, so the fallback must stay in the file for anonymous reads.
    expect(html).toContain('<meta name="apple-mobile-web-app-title" content="Neha" />');
    expect(html).toContain("<title>Neha</title>");
    // WebKit drops credentials on a manifest fetch unless the link opts in; the
    // Space server depends on that cookie to name an installed client.
    const manifestTag = html.match(/<link\b[^>]*\brel="manifest"[^>]*>/)?.[0];
    expect(manifestTag).toContain('crossorigin="use-credentials"');
    const appleTouchTag = html.match(/<link\b[^>]*\brel="apple-touch-icon"[^>]*>/)?.[0];
    if (!appleTouchTag) throw new Error("index.html declares an apple-touch-icon link");
    const appleTouchHref = appleTouchTag.match(/\bhref="([^"]+)"/)?.[1];
    const appleTouchSizes = appleTouchTag.match(/\bsizes="(\d+x\d+)"/)?.[1];
    if (!appleTouchHref || !appleTouchSizes) {
      throw new Error("the apple-touch-icon link declares href and sizes");
    }
    const appleTouch = pngHeader(appleTouchHref);
    expect(`${appleTouch.width}x${appleTouch.height}`).toBe(appleTouchSizes);
    expect(appleTouch.colorType, "the apple-touch-icon is opaque RGB").toBe(2);
  });
});
