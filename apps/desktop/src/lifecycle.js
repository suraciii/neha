// Pure desktop-window lifecycle rules shared by the shell and its tests.

// macOS keeps the shell in the Dock and Windows in the status item; Linux has
// no equivalent keep-alive surface and quits with its last window.
function keepsRunningPlatform(platform) {
  return platform === "darwin" || platform === "win32";
}

function hidesOnClose({ platform, quitting, quitOnClose, capture }) {
  return keepsRunningPlatform(platform) && !quitting && quitOnClose !== true && !capture;
}

function quitsWhenAllWindowsClosed({ platform, quitOnClose, quitting }) {
  return !keepsRunningPlatform(platform) || quitOnClose === true || quitting === true;
}

/**
 * Whether closing the last window leaves the shell running.
 *
 * macOS and Windows hide the window instead of quitting with their last
 * window, and the User's Quit when window closes choice wins. Linux always
 * quits with the last window, and the screenshot harness quits too.
 */
function keepsRunningOnClose({ platform, quitOnClose, capture }) {
  return keepsRunningPlatform(platform) && quitOnClose !== true && capture !== true;
}

module.exports = { hidesOnClose, keepsRunningOnClose, quitsWhenAllWindowsClosed };
