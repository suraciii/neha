// Pure startup helpers for the desktop shell. The Electron entry point imports
// these; unit tests can require this file without starting Electron.

/**
 * Reads one line of the Space's startup output.
 *
 * The CLI prints the loopback address first and, on a fresh Space, a
 * Setup line and a browser URL. Keeping this parser separate makes the
 * line protocol testable without spawning a Space.
 *
 * @param {string} line
 * @returns {{ listening?: string, setup?: string, browser?: string } | null}
 */
function parseStartupLine(line) {
  const listening = line.match(/Neha is listening on (http:\/\/\S+)/);
  if (listening) return { listening: listening[1] };

  const setup = line.match(/Setup: (http:\/\/\S+)/);
  if (setup) return { setup: setup[1] };

  // A Dual-Origin Local Space (Remote Access on) prints the browser host it
  // keeps for this computer instead of the single-origin browser line.
  const localBrowser = line.match(/Local browser: (http:\/\/\S+)/);
  if (localBrowser) return { browser: localBrowser[1] };

  const browser = line.match(/Open in a browser: (http:\/\/\S+)/);
  if (browser) return { browser: browser[1] };

  return null;
}

/** Prefers the one-time Setup URL over a plain browser origin. */
function startupUrl(started, origin) {
  return started.setup || started.browser || `${origin}/`;
}

module.exports = { parseStartupLine, startupUrl };
