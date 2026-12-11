// Pure desktop-window lifecycle rules shared by the shell and its tests.

function hidesOnClose({ platform, quitting, quitOnClose, capture }) {
  return platform === "darwin" && !quitting && !quitOnClose && !capture;
}

function quitsWhenAllWindowsClosed({ platform, quitOnClose, quitting }) {
  return platform !== "darwin" || quitOnClose === true || quitting === true;
}

/**
 * Whether closing the last window leaves the shell running.
 *
 * Only macOS hides the window instead of quitting, and even there the User's
 * Quit when window closes choice wins. Windows and Linux always quit with the
 * last window, and the screenshot harness quits too.
 */
function keepsRunningOnClose({ platform, quitOnClose, capture }) {
  return platform === "darwin" && quitOnClose !== true && capture !== true;
}

module.exports = { hidesOnClose, keepsRunningOnClose, quitsWhenAllWindowsClosed };
