import { fileURLToPath } from "node:url";
import solid from "@solidjs/vite-plugin";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";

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

export default defineConfig({
  css: {
    // Vite 8 bundles Lightning CSS. The native nesting and the cascade layers
    // the client authors are lowered here, and one compressor handles both.
    transformer: "lightningcss",
  },
  plugins: [solid(), deferEntryStyles()],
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
