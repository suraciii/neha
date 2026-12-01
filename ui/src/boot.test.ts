import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const html = readFileSync(resolve(process.cwd(), "index.html"), "utf8");

describe("the static boot state", () => {
  it("paints before the app module is requested", () => {
    const boot = html.indexOf('id="boot"');
    const app = html.indexOf('src="/src/app/index.tsx"');

    expect(boot).toBeGreaterThan(-1);
    expect(app).toBeGreaterThan(-1);
    expect(boot).toBeLessThan(app);
    expect(html).toContain('href="/boot.css" media="print" data-neha-style');
    expect(html).toContain('src="/boot.js" async');
  });

  it("announces the opening state and offers the no-script answer", () => {
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-live="polite"');
    expect(html).toContain("<noscript>");
  });
});
