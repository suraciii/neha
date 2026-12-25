#!/usr/bin/env node
// A tiny stand-in for the bundled `neha` binary's private pairing commands.
//
// Controller tests need the shell's spawn/JSON contract without a Rust build;
// the real locking and validation are covered by the Rust unit tests and by
// pairing-cli.test.js when a binary is available.
const fs = require("node:fs");
const path = require("node:path");

const args = process.argv.slice(2);
const home = process.env.NEHA_COMPUTER_HOME;
const file = home && path.join(home, "computer.json");

// The CLI's stable key: a Local Space's browser hostname drops its port.
function stableKey(url) {
  const parsed = new URL(url);
  return parsed.protocol === "http:" && /^neha-[0-9a-f]{16}\.localhost$/.test(parsed.hostname)
    ? `http://${parsed.hostname}`
    : parsed.origin;
}

function read() {
  try {
    const body = JSON.parse(fs.readFileSync(file, "utf8"));
    if (body?.version === 2 && Array.isArray(body.spaces)) {
      return body.spaces.map((space) => ({
        ...space,
        space_key: space.space_key ?? stableKey(space.space_url),
      }));
    }
    if (body && typeof body.space_url === "string") {
      return [{ ...body, space_key: body.space_key ?? stableKey(body.space_url) }];
    }
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
  return [];
}

function write(spaces) {
  fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  const temporary = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temporary, JSON.stringify({ version: 2, spaces }, null, 2), { mode: 0o600 });
  fs.renameSync(temporary, file);
  fs.chmodSync(file, 0o600);
}

async function withLock(operation) {
  fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  const lock = `${file}.lock`;
  let descriptor;
  for (let attempt = 0; attempt < 200; attempt += 1) {
    try {
      descriptor = fs.openSync(lock, "wx", 0o600);
      break;
    } catch (error) {
      if (error.code !== "EEXIST") throw error;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  }
  if (descriptor === undefined) throw new Error("lock timeout");
  try {
    return await operation();
  } finally {
    try {
      fs.closeSync(descriptor);
    } catch {}
    try {
      fs.unlinkSync(lock);
    } catch {}
  }
}

function flag(name) {
  const index = args.indexOf(name);
  return index < 0 ? undefined : args[index + 1];
}

async function apply() {
  const operation = flag("--operation");
  const spaceKey = flag("--space");
  const spaceUrl = flag("--space-url");
  const spaces = read();
  const index = spaces.findIndex((space) => space.space_key === spaceKey);
  let changed = false;
  if (operation === "upsert") {
    let token = "";
    for await (const chunk of process.stdin) token += chunk;
    const supplied = JSON.parse(token).token;
    const record = {
      space_key: spaceKey,
      space_url: spaceUrl,
      computer: flag("--computer"),
      token: supplied,
      workspace: flag("--working-dir"),
    };
    if (index >= 0) spaces[index] = record;
    else spaces.push(record);
    changed = true;
  } else if (operation === "refresh") {
    if (index < 0) process.exit(3);
    spaces[index].space_url = spaceUrl;
    changed = true;
  } else if (operation === "remove-if") {
    const computer = flag("--computer");
    // Like the CLI: only the record naming the given Computer goes.
    if (index >= 0 && (computer === undefined || spaces[index].computer === computer)) {
      spaces.splice(index, 1);
      changed = true;
    }
  } else if (operation === "migrate") {
    const fromKey = flag("--from-key");
    const workspace = flag("--working-dir");
    if (index < 0) {
      const old = spaces.findIndex(
        (space) => space.space_key === fromKey && space.workspace === workspace,
      );
      if (old >= 0) {
        spaces[old].space_key = spaceKey;
        spaces[old].space_url = spaceUrl;
        changed = true;
      }
    }
  } else {
    process.exit(2);
  }
  if (changed) write(spaces);
  process.stdout.write(`${JSON.stringify({ changed })}\n`);
}

async function main() {
  if (args[0] !== "computer") process.exit(2);
  if (args[1] === "unpair") {
    await withLock(async () => {
      const key = flag("--space");
      const spaces = read();
      const kept = spaces.filter((space) => space.space_key !== key);
      if (kept.length === spaces.length) {
        process.exitCode = 3;
        return;
      }
      write(kept);
    });
    return;
  }
  if (args[1] === "pairings" && args[2] === "--json") {
    const spaces = read().map(({ token: _token, ...space }) => space);
    process.stdout.write(`${JSON.stringify({ version: 2, spaces })}\n`);
    return;
  }
  if (args[1] === "pairings" && args[2] === "apply") {
    await withLock(apply);
    return;
  }
  process.exit(2);
}

main().catch(() => process.exit(1));
