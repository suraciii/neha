// The production build enforces these rules against the real chunk graph in
// `scripts/bundle-boundaries.mjs`; this suite keeps the rule logic itself from
// weakening (for example by dropping a guarded entry or a path pattern).
import { describe, expect, it } from "vitest";

import type { GuardChunk } from "../scripts/bundle-boundaries.mjs";
import { BUNDLE_BOUNDARY_RULES, bundleBoundaryViolations } from "../scripts/bundle-boundaries.mjs";

interface ChunkSpec {
  name?: string;
  isEntry?: boolean;
  imports?: string[];
  dynamicImports?: string[];
  modules?: string[];
}

function chunk(fileName: string, spec: ChunkSpec = {}): GuardChunk {
  const modules = Object.fromEntries(
    (spec.modules ?? []).map((id) => [id, { renderedLength: 1, code: "" }]),
  );
  return {
    type: "chunk",
    fileName,
    name: spec.name ?? fileName,
    isEntry: spec.isEntry ?? false,
    imports: spec.imports ?? [],
    dynamicImports: spec.dynamicImports ?? [],
    modules,
  } as unknown as GuardChunk;
}

const root = "/repo/ui";

function cleanBuild(): GuardChunk[] {
  return [
    chunk("assets/orb.js", {
      name: "companionOrb",
      isEntry: true,
      imports: ["assets/shared-desktop.js"],
      modules: [
        `${root}/src/app/companion-orb.tsx`,
        `${root}/src/pages/companion-orb/ui/CompanionOrb.tsx`,
      ],
    }),
    chunk("assets/picker.js", {
      name: "companionPicker",
      isEntry: true,
      modules: [
        `${root}/src/app/companion-picker.tsx`,
        `${root}/src/pages/companion-picker/ui/CompanionPicker.tsx`,
      ],
    }),
    chunk("assets/bar.js", {
      name: "companionBar",
      isEntry: true,
      modules: [
        `${root}/src/app/companion-bar.tsx`,
        `${root}/src/pages/companion-bar/ui/CompanionBar.tsx`,
        // The Bar renders Markdown replies and records dictation in place.
        `${root}/src/shared/ui/Markdown/Markdown.tsx`,
        "/repo/ui/node_modules/.pnpm/micromark@4.0.3/node_modules/micromark/index.js",
        `${root}/src/shared/dictation/recorder.ts`,
      ],
    }),
    chunk("assets/console.js", {
      name: "console",
      isEntry: true,
      modules: [
        `${root}/src/app/console.tsx`,
        `${root}/src/shared/http/client/client.ts`,
        `${root}/src/shared/api/wire/wire.ts`,
        `${root}/src/shared/lib/errors/protocolError.ts`,
      ],
    }),
    chunk("assets/shared-desktop.js", {
      modules: [`${root}/src/shared/desktop/index.ts`],
    }),
  ];
}

describe("the lightweight entry bundle guard", () => {
  it("guards exactly the four lightweight entries", () => {
    expect(Object.keys(BUNDLE_BOUNDARY_RULES)).toEqual([
      "companionOrb",
      "companionPicker",
      "companionBar",
      "console",
    ]);
  });

  it("accepts the clean real-shaped graphs, including the Bar's Markdown and dictation", () => {
    expect(bundleBoundaryViolations(cleanBuild())).toEqual([]);
  });

  it("reports forbidden modules reached through static and dynamic imports", () => {
    const build = cleanBuild();
    build.push(
      chunk("assets/markdown.js", {
        modules: [
          `${root}/src/shared/ui/Markdown/Markdown.tsx`,
          "/repo/ui/node_modules/.pnpm/micromark-util-character@2.1.1/node_modules/micromark-util-character/index.js",
        ],
      }),
      chunk("assets/ws.js", {
        modules: [`${root}/src/shared/api/ws/ws.ts`],
      }),
      chunk("assets/voice.js", {
        modules: [`${root}/src/shared/voice/voiceSession.ts`],
      }),
      chunk("assets/dictation.js", {
        modules: [`${root}/src/shared/dictation/recorder.ts`],
      }),
    );
    const orb = build.find((output) => output.name === "companionOrb");
    if (!orb) throw new Error("fixture has no companionOrb entry");
    orb.dynamicImports = ["assets/markdown.js", "assets/voice.js", "assets/dictation.js"];
    const consoleEntry = build.find((output) => output.name === "console");
    if (!consoleEntry) throw new Error("fixture has no console entry");
    consoleEntry.imports = ["assets/ws.js"];

    const violations = bundleBoundaryViolations(build);
    expect(violations).toEqual(
      expect.arrayContaining([
        expect.stringContaining("companionOrb: pulls Markdown renderer"),
        expect.stringContaining("companionOrb: pulls voice session"),
        expect.stringContaining("companionOrb: pulls dictation audio"),
        expect.stringContaining("companionOrb: pulls multi-package Markdown parser"),
        expect.stringContaining("console: pulls WebSocket transport"),
      ]),
    );
  });

  it("keeps the Bar's real Markdown parser allowed but rejects an HTTP client", () => {
    const build = cleanBuild();
    build.push(
      chunk("assets/http.js", {
        modules: [`${root}/src/shared/http/client/client.ts`],
      }),
    );
    const bar = build.find((output) => output.name === "companionBar");
    if (!bar) throw new Error("fixture has no companionBar entry");
    bar.imports = ["assets/http.js"];
    expect(bundleBoundaryViolations(build)).toEqual([
      expect.stringContaining("companionBar: pulls HTTP client"),
    ]);
  });

  it("fails closed when a guarded entry disappears from the build", () => {
    const build = cleanBuild().filter((output) => output.name !== "console");
    expect(bundleBoundaryViolations(build)).toEqual([
      "console: guarded entry chunk is missing from the build",
    ]);
  });
});
