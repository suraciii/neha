// The lightweight browser entries must not inherit the main client's heavy
// modules through a shared barrel. These rules run against the real chunk graph
// of the production build (see vite.config.ts), so the check costs no extra
// build in `just ui-check`; the Vitest suite verifies the rule logic itself.

const pathRules = {
  ws: /\/src\/shared\/api\/ws\//,
  voice: /\/src\/shared\/voice\//,
  dictation: /\/src\/shared\/dictation\//,
  http: /\/src\/shared\/http\//,
  markdown: /\/src\/shared\/ui\/Markdown\//,
  companionBar: /\/src\/pages\/companion-bar\//,
  generatedCommands: /\/src\/generated\/commands\.ts$/,
  micromark: /\/node_modules\/(?:\.pnpm\/)?micromark(?:[-@/])/,
};

const sharedForgotten = [
  ["WebSocket transport", pathRules.ws],
  ["voice session and synthesis", pathRules.voice],
  ["generated command runtime", pathRules.generatedCommands],
  ["multi-package Markdown parser", pathRules.micromark],
];

export const BUNDLE_BOUNDARY_RULES = {
  companionOrb: [
    ...sharedForgotten,
    ["dictation audio", pathRules.dictation],
    ["Markdown renderer", pathRules.markdown],
    ["CompanionBar page", pathRules.companionBar],
    ["HTTP client", pathRules.http],
  ],
  companionPicker: [
    ...sharedForgotten,
    ["dictation audio", pathRules.dictation],
    ["Markdown renderer", pathRules.markdown],
    ["CompanionBar page", pathRules.companionBar],
    ["HTTP client", pathRules.http],
  ],
  // The Bar renders Markdown replies and records dictation in the page, so
  // both are real dependencies. It keeps connect-src 'none': no WebSocket,
  // voice API, HTTP client, or command map may enter its graph.
  companionBar: [
    ["WebSocket transport", pathRules.ws],
    ["voice session and synthesis", pathRules.voice],
    ["generated command runtime", pathRules.generatedCommands],
    ["HTTP client", pathRules.http],
  ],
  console: [...sharedForgotten, ["Markdown renderer", pathRules.markdown]],
};

function normalise(id) {
  return id.replaceAll("\\", "/");
}

function collectReachable(chunksByFile, start) {
  const seen = new Set();
  const modules = new Map();
  const queue = [start.fileName];
  while (queue.length > 0) {
    const file = queue.pop();
    if (seen.has(file)) continue;
    seen.add(file);
    const chunk = chunksByFile.get(file);
    if (!chunk) continue;
    for (const id of Object.keys(chunk.modules ?? {})) {
      modules.set(normalise(id), file);
    }
    queue.push(...(chunk.imports ?? []), ...(chunk.dynamicImports ?? []));
  }
  return modules;
}

/**
 * Returns one message per forbidden module reachable from a guarded entry.
 * Accepts Vite/Rollup output chunks (the production `generateBundle` bundle).
 */
export function bundleBoundaryViolations(outputs, rules = BUNDLE_BOUNDARY_RULES) {
  const chunks = outputs.filter((output) => output.type === "chunk");
  const byName = new Map();
  const byFile = new Map();
  for (const chunk of chunks) {
    byFile.set(chunk.fileName, chunk);
    if (chunk.isEntry) byName.set(chunk.name, chunk);
  }
  const violations = [];
  for (const [entryName, forbidden] of Object.entries(rules)) {
    const entry = byName.get(entryName);
    if (!entry) {
      violations.push(`${entryName}: guarded entry chunk is missing from the build`);
      continue;
    }
    const modules = collectReachable(byFile, entry);
    for (const [label, pattern] of forbidden) {
      for (const id of modules.keys()) {
        if (pattern.test(id)) violations.push(`${entryName}: pulls ${label} (${id})`);
      }
    }
  }
  return violations;
}

export function bundleBoundaryPlugin() {
  return {
    name: "neha-bundle-boundaries",
    apply: "build",
    generateBundle(_options, bundle) {
      const violations = bundleBoundaryViolations(Object.values(bundle));
      if (violations.length > 0) {
        this.error(`UI bundle boundary violations:\n${violations.join("\n")}`);
      }
    },
  };
}
