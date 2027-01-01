import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { basename, extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import solid from "@solidjs/vite-plugin";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";

import { bundleBoundaryPlugin } from "./scripts/bundle-boundaries.mjs";

// `neha serve` prints the browser hostname; set NEHA_SPACE to that URL for
// dev. The proxy preserves the dev origin's Host so the Space sees the same
// per-Space hostname and accepts the cookie.
const configured = process.env.NEHA_SPACE;
const browser = configured ? new URL(configured) : null;
const backend = browser ? `http://127.0.0.1:${browser.port || "7337"}` : "http://127.0.0.1:7337";

// The static loader owns the first paint. The app's stylesheets must not hold
// that paint while they are fetched, so the entry page marks them for
// activation after the document parses; the app entry waits for that step.
function deferEntryStyles(): Plugin {
  return {
    name: "neha-defer-entry-styles",
    transformIndexHtml: {
      order: "post",
      handler(html, ctx) {
        if (ctx.path !== "/index.html" && !ctx.path.endsWith("/index.html")) return html;
        return html.replace(
          /<link rel="stylesheet" crossorigin href="([^"]+)"\s*\/?>/g,
          '<link rel="stylesheet" crossorigin href="$1" media="print" data-neha-style />',
        );
      },
    },
  };
}

// Content-hashes the static boot and icon sprite files into `/assets/*` during
// production builds so they receive `immutable` caching and never force
// blocking revalidation round-trips, while keeping `ui/public/` intact for dev,
// Vitest, and strict CSP (`script-src 'self'; style-src 'self'`). The unhashed
// copies remain in `dist/` alongside `/assets/*` so N-1 HTML documents served
// during rolling upgrades can still load their static boot assets.
function hashStaticAssets(): Plugin {
  const uiDir = fileURLToPath(new URL(".", import.meta.url));
  const publicDir = resolve(uiDir, "public");
  let isBuild = false;
  const names = ["theme-boot.js", "boot.css", "boot.js", "sprite.svg"] as const;
  type StaticName = (typeof names)[number];
  const entries = new Map<StaticName, { source: Buffer; fileName: string; url: string }>();

  function loadEntries(): void {
    if (entries.size > 0) return;
    for (const name of names) {
      const source = readFileSync(resolve(publicDir, name));
      const hash = createHash("sha256").update(source).digest("hex").slice(0, 8);
      const ext = extname(name);
      const stem = basename(name, ext);
      const fileName = `assets/${stem}-${hash}${ext}`;
      entries.set(name, { source, fileName, url: `/${fileName}` });
    }
  }

  function entryOf(name: StaticName): { source: Buffer; fileName: string; url: string } {
    loadEntries();
    const entry = entries.get(name);
    if (!entry) throw new Error(`missing static asset: ${name}`);
    return entry;
  }

  return {
    name: "neha-hash-static-assets",
    config(_config, env) {
      isBuild = env.command === "build";
      if (isBuild) {
        return {
          define: {
            __NEHA_SPRITE_URL__: JSON.stringify(entryOf("sprite.svg").url),
          },
        };
      }
      return {
        define: {
          __NEHA_SPRITE_URL__: JSON.stringify("/sprite.svg"),
        },
      };
    },
    configResolved(config) {
      isBuild = config.command === "build";
    },
    generateBundle() {
      if (!isBuild) return;
      loadEntries();
      for (const { fileName, source } of entries.values()) {
        this.emitFile({ type: "asset", fileName, source });
      }
    },
    transformIndexHtml: {
      order: "post",
      handler(html, ctx) {
        if (!isBuild) return html;
        let next = html
          .replace(/src="\/theme-boot\.js"/g, `src="${entryOf("theme-boot.js").url}"`)
          .replace(/href="\/boot\.css"/g, `href="${entryOf("boot.css").url}"`)
          .replace(/src="\/boot\.js"/g, `src="${entryOf("boot.js").url}"`);
        if (
          ctx.path === "/index.html" ||
          ctx.path.endsWith("/index.html") ||
          ctx.path === "/console.html" ||
          ctx.path.endsWith("/console.html")
        ) {
          const sprite = entryOf("sprite.svg").url;
          next = next.replace(
            "</head>",
            `    <link rel="preload" as="image" type="image/svg+xml" href="${sprite}" />\n  </head>`,
          );
        }
        return next;
      },
    },
  };
}

// A new asset set must install a new worker before activate can retire the
// old shell. Keep the public worker untouched for dev and include its manual
// version bump for stable URLs (fonts and icons) in the build fingerprint.
function versionShell(): Plugin {
  return {
    name: "neha-version-shell",
    apply: "build",
    generateBundle: {
      order: "post",
      handler(_, bundle) {
        const worker = readFileSync(new URL("./public/sw.js", import.meta.url), "utf8");
        const assets = Object.keys(bundle)
          .filter((name) => name.startsWith("assets/"))
          .sort();
        const version = createHash("sha256")
          .update(worker)
          .update(assets.join("\n"))
          .digest("hex")
          .slice(0, 8);
        const source = worker.replace(
          /const SHELL = "neha-shell-v\d+";/,
          `const SHELL = "neha-shell-${version}";`,
        );
        if (source === worker) this.error("Missing service worker shell version");
        this.emitFile({ type: "asset", fileName: "sw.js", source });
      },
    },
  };
}

// Copies the curated offline widget runtime libraries (Chart.js, KaTeX, D3)
// into `dist/widget-libs/` during production builds so `neha-space` serves
// them from `'self'` and inlines them when promoting a widget to a Page with
// zero external CDN requests. `@font-face` rules are stripped from `katex.css`
// because opaque `srcdoc` frames cannot fetch relative font files.
function bundleWidgetLibs(): Plugin {
  const uiDir = fileURLToPath(new URL(".", import.meta.url));
  let isBuild = false;
  return {
    name: "neha-bundle-widget-libs",
    configResolved(config) {
      isBuild = config.command === "build";
    },
    generateBundle() {
      if (!isBuild) return;
      const files: Array<{ fileName: string; from: string; stripFontFace?: boolean }> = [
        { fileName: "widget-libs/chart.js", from: "node_modules/chart.js/dist/chart.umd.min.js" },
        { fileName: "widget-libs/katex.js", from: "node_modules/katex/dist/katex.min.js" },
        {
          fileName: "widget-libs/katex.css",
          from: "node_modules/katex/dist/katex.min.css",
          stripFontFace: true,
        },
        { fileName: "widget-libs/d3.js", from: "node_modules/d3/dist/d3.min.js" },
      ];
      for (const entry of files) {
        const raw = readFileSync(resolve(uiDir, entry.from), "utf8");
        const source = entry.stripFontFace ? raw.replace(/@font-face\{[^}]*\}/g, "") : raw;
        this.emitFile({ type: "asset", fileName: entry.fileName, source });
      }
    },
  };
}

export default defineConfig({
  css: {
    // Vite 8 bundles Lightning CSS. The native nesting and the cascade layers
    // the client authors are lowered here, and one compressor handles both.
    transformer: "lightningcss",
  },
  plugins: [
    solid(),
    deferEntryStyles(),
    hashStaticAssets(),
    versionShell(),
    bundleWidgetLibs(),
    bundleBoundaryPlugin(),
  ],
  resolve: {
    // The client is organized by Feature-Sliced Design; `@/` names `src/` so a
    // slice can be imported without counting directory levels.
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
  server: {
    host: browser?.hostname,
    port: 5173,
    proxy: {
      "/api": { target: backend, changeOrigin: false, ws: true },
      "/healthz": { target: backend, changeOrigin: false },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      input: {
        app: fileURLToPath(new URL("./index.html", import.meta.url)),
        desktop: fileURLToPath(new URL("./desktop.html", import.meta.url)),
        spaces: fileURLToPath(new URL("./spaces.html", import.meta.url)),
        console: fileURLToPath(new URL("./console.html", import.meta.url)),
        companionOrb: fileURLToPath(new URL("./companion-orb.html", import.meta.url)),
        companionBar: fileURLToPath(new URL("./companion-bar.html", import.meta.url)),
        companionPicker: fileURLToPath(new URL("./companion-picker.html", import.meta.url)),
      },
    },
  },
  test: {
    environment: "jsdom",
    pool: "vmForks",
    // The host also runs the production Space; cap workers so a full UI run
    // does not fan out across every core and starve the host.
    maxWorkers: 4,
    // First-open cold pages evaluate a code chunk inside the test; under a
    // loaded parallel test run that can outlast Vitest's shorter default while
    // a waitFor is still polling for the surface to paint.
    testTimeout: 20000,
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["./src/test/i18n.ts"],
    // `hostStyles.ts` reads tokens.css through `?raw`; Vitest stubs CSS imports
    // to an empty module unless the sheet is in the CSS pipeline.
    css: { include: [/shared\/styles\/tokens\.css/] },
  },
});
