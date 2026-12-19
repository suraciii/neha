// Stamps the built client with the release identity the Space reports.
//
// The identity covers everything the browser loads as the shell: the entry
// HTML (before the stamp is added) and every other built file. Content-named
// assets already carry their own hash, but stable boot resources such as
// /boot.css keep their name across builds, so their bytes are part of the
// digest too. The Space reads the same meta tag from the index.html it serves,
// and a page compares it with its own.
import { createHash } from "node:crypto";
import { readdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { assertNoTopLevelAwait } from "./no-top-level-await.mjs";

const ui = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(ui, "dist");
const index = join(dist, "index.html");
const pkg = JSON.parse(await readFile(join(ui, "package.json"), "utf8"));

// A repeated stamp is replaced, so the digest always covers the bare shell.
const html = (await readFile(index, "utf8")).replace(
  /[ \t]*<meta name="neha-build"[^>]*>\r?\n?/g,
  "",
);
if (!html.includes("</head>")) throw new Error("the built shell has no </head>");

const digest = createHash("sha256").update(`${pkg.version}\n${html}`);

async function walk(directory) {
  const entries = await readdir(directory, { withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) files.push(...(await walk(path)));
    else if (entry.isFile()) files.push(path);
  }
  return files;
}

for (const file of (await walk(dist)).sort()) {
  if (file === index) continue;
  digest.update(`\n${relative(dist, file)}\0`);
  digest.update(await readFile(file));
}

// A lazy chunk whose module evaluation awaits a browser API that never settles
// leaves its import() pending forever (novnc/noVNC#2034 deadlocked the Screen
// panel on Android Chromium). Every built module must finish evaluation before
// the runtime attaches it; refuse any top-level await in the shipped assets.
const assets = join(dist, "assets");
for (const file of (await walk(assets)).sort()) {
  if (!file.endsWith(".js")) continue;
  assertNoTopLevelAwait(await readFile(file, "utf8"), relative(dist, file));
}

const identity = `${pkg.version}+${digest.digest("hex").slice(0, 12)}`;
await writeFile(
  index,
  html.replace("</head>", `    <meta name="neha-build" content="${identity}" />\n  </head>`),
);
console.log(`neha-build ${identity}`);
