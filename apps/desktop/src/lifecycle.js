// Pure desktop-window lifecycle rules shared by the shell and its tests.

function hidesOnClose({ platform, quitting, quitOnClose, capture }) {
  return platform === "darwin" && !quitting && !quitOnClose && !capture;
}

function quitsWhenAllWindowsClosed({ platform, quitOnClose, quitting }) {
  return platform !== "darwin" || quitOnClose === true || quitting === true;
}

module.exports = { hidesOnClose, quitsWhenAllWindowsClosed };
