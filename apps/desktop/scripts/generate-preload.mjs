// Builds the sandbox-safe preload from its template and the shared channel
// table. A sandboxed preload cannot require a local module, so the channel map
// is written into the generated file; `--check` fails when it is stale.
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const templatePath = path.join(root, "src/preload.template.js");
const outputPath = path.join(root, "src/preload.js");
const { CHANNELS } = require(path.join(root, "src/ipc-channels.js"));

const map = Object.entries(CHANNELS)
  .map(([name, channel]) => `  ${name}: ${JSON.stringify(channel)},`)
  .join("\n");
const generated = fs
  .readFileSync(templatePath, "utf8")
  .replace("__CHANNELS__", `Object.freeze({\n${map}\n})`);

if (process.argv.includes("--check")) {
  const current = fs.existsSync(outputPath) ? fs.readFileSync(outputPath, "utf8") : "";
  if (current !== generated) {
    console.error("src/preload.js is stale; run `pnpm --dir apps/desktop run channels`");
    process.exit(1);
  }
  console.log("preload channels are generated from src/ipc-channels.js");
} else {
  fs.writeFileSync(outputPath, generated);
  console.log(
    `wrote ${path.relative(root, outputPath)} from ${Object.keys(CHANNELS).length} channels`,
  );
}
