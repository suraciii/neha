// The command line for the configured `neha` CLI.
//
// A configured binary is normally the bundled executable, but tests and
// developers point `NEHA_BIN` at a Node script that answers the same CLI
// commands. Windows starts a process through `CreateProcess`, which reads only
// PE executables and does not honor a shebang: handing it a `.js` file fails
// with EFTYPE. A configured script is therefore run by this runtime's own Node
// executable (`process.execPath <script> ...args`), which works on every
// platform. A real binary path is launched unchanged, so the packaged app
// spawns its bundled sidecar exactly as before.
const path = require("node:path");

const SCRIPT_EXTENSIONS = new Set([".js", ".cjs", ".mjs"]);

/**
 * How to launch `binaryPath` with the CLI `args`.
 *
 * The caller keeps its own `spawn`/`spawnSync` binding and options. `env`
 * holds variables the child needs and must be merged over the caller's
 * environment: when the shell runs under Electron, `process.execPath` is the
 * Electron executable, which interprets the script only with
 * `ELECTRON_RUN_AS_NODE=1`. Plain Node ignores the variable.
 *
 * @param {string} binaryPath
 * @param {string[]} args
 * @returns {{ command: string, args: string[], env: Record<string, string> }}
 */
function cliInvocation(binaryPath, args) {
  if (!SCRIPT_EXTENSIONS.has(path.extname(String(binaryPath)).toLowerCase())) {
    return { command: binaryPath, args, env: {} };
  }
  return {
    command: process.execPath,
    args: [binaryPath, ...args],
    env: { ELECTRON_RUN_AS_NODE: "1" },
  };
}

module.exports = { cliInvocation };
