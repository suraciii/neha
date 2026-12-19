// Rejects any top-level await in a built module. A module that awaits at
// evaluation time leaves its import() pending until that promise settles; a
// browser API that never settles then deadlocks the whole lazy chunk before
// any of its code (or timeout) can run. The check parses the real AST with the
// same Oxc parser Vite uses, and never descends into function bodies or class
// static blocks, where await is legal and not part of module evaluation.
import { parseSync } from "vite";

const STOP_TYPES = new Set([
  "FunctionDeclaration",
  "FunctionExpression",
  "ArrowFunctionExpression",
  "StaticBlock",
]);

function collect(node, found) {
  if (node === null || typeof node !== "object") return;
  if (Array.isArray(node)) {
    for (const child of node) collect(child, found);
    return;
  }
  const type = typeof node.type === "string" ? node.type : null;
  if (type === "AwaitExpression") {
    found.push(typeof node.start === "number" ? node.start : 0);
    return;
  }
  if (type !== null && STOP_TYPES.has(type)) return;
  for (const [key, value] of Object.entries(node)) {
    if (key === "type" || key === "start" || key === "end" || key === "loc" || key === "range") {
      continue;
    }
    collect(value, found);
  }
}

// Returns the offsets of every AwaitExpression evaluated at module top level.
export function topLevelAwaitOffsets(source, filename = "module.js") {
  const parsed = parseSync(filename, source);
  if (parsed.errors.length > 0) {
    throw new Error(
      `${filename}: cannot parse built module: ${parsed.errors.map((error) => error.message).join("; ")}`,
    );
  }
  const found = [];
  collect(parsed.program, found);
  return found;
}

// Throws with the file name and byte offset of the first top-level await.
export function assertNoTopLevelAwait(source, filename = "module.js") {
  const offsets = topLevelAwaitOffsets(source, filename);
  if (offsets.length > 0) {
    throw new Error(
      `${filename} has a top-level await at offset ${offsets[0]}; a built module must not block module evaluation`,
    );
  }
}
