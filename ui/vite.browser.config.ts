import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import solid from "@solidjs/vite-plugin";
import type { Plugin } from "vite";
import { defineConfig } from "vite";

const uiRoot = fileURLToPath(new URL(".", import.meta.url));
const repository = resolve(uiRoot, "..");
const outDir = process.env.NEHA_BROWSER_GATE_DIST;
if (!outDir) {
  throw new Error(
    "NEHA_BROWSER_GATE_DIST must name a temporary build directory outside the repository",
  );
}

// A reproducible red check against another BoardLanes revision, normally the
// pre-PR2 commit via NEHA_BROWSER_GATE_BASELINE_REF. The normal gate never sets
// this; the overlay keeps the production files untouched.
function baselineBoardLanes(): Plugin {
  const ref = process.env.NEHA_BROWSER_GATE_BASELINE_REF ?? "HEAD";
  const directory = mkdtempSync(join(tmpdir(), "neha-board-lanes-baseline-"));
  process.once("exit", () => rmSync(directory, { recursive: true, force: true }));
  const tsx = join(directory, "BoardLanes.tsx");
  const css = join(directory, "BoardLanes.css");
  for (const [extension, destination] of [
    ["tsx", tsx],
    ["css", css],
  ] as const) {
    writeFileSync(
      destination,
      execFileSync("git", ["show", `${ref}:ui/src/pages/boards/ui/BoardLanes.${extension}`], {
        cwd: repository,
        encoding: "utf8",
      }),
    );
  }
  return {
    name: "neha-board-lanes-baseline",
    enforce: "pre",
    resolveId(source, importer) {
      if (
        (source === "./BoardLanes" &&
          (importer?.endsWith("/pages/boards/ui/BoardView.tsx") ||
            importer?.endsWith("/pages/boards/ui/AllTasksView.tsx"))) ||
        source.endsWith("/BoardLanes.tsx")
      ) {
        return tsx;
      }
      if (source === "./BoardLanes.css" && importer === tsx) return css;
      return null;
    },
  };
}

export default defineConfig({
  root: uiRoot,
  css: { transformer: "lightningcss" },
  plugins: [
    solid(),
    ...(process.env.NEHA_BROWSER_GATE_BASELINE === "1" ? [baselineBoardLanes()] : []),
  ],
  resolve: {
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
  publicDir: fileURLToPath(new URL("./public", import.meta.url)),
  build: {
    outDir,
    emptyOutDir: true,
    rollupOptions: {
      input: {
        boardLanes: fileURLToPath(new URL("./browser/board-lanes.html", import.meta.url)),
        uiGeometry: fileURLToPath(new URL("./browser/ui-geometry.html", import.meta.url)),
        threadStyles: fileURLToPath(new URL("./browser/thread-styles.html", import.meta.url)),
        computerUse: fileURLToPath(new URL("./browser/computer-use.html", import.meta.url)),
      },
    },
  },
});
