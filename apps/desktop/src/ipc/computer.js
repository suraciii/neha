// Local Computer pairing and status IPC for Space pages.

const { CHANNELS } = require("../ipc-channels");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerComputerIpc(runtime) {
  const { ctx, ipcMain, session, selection, localComputerId, messageOf, spaceKeyForMainFrame } =
    runtime;

  // One-click pairing never takes a URL: the Space is the sender's own view.
  // The native dialog inside `connectLocalComputer` is the consent gate, so no
  // renderer can pair this machine without one. Only the one-use code crosses
  // back; the token and polling secret stay in the main process.
  ipcMain.handle(CHANNELS.localComputerConnect, async (/** @type {IpcInvokeEvent} */ event) => {
    const key = spaceKeyForMainFrame(event);
    if (key === null) return { ok: false, message: "this page is not a Space" };
    return ctx.connectLocalComputer(key);
  });

  // Retries this machine's Local Computer for the sender Space. For a Hosted
  // Space, this restarts the existing paired daemon without minting a new
  // Computer record; for the Local Space, it buys a ticket with the session
  // cookie so retry needs no pairing code or command line.
  ipcMain.handle(CHANNELS.localComputerRetry, async (/** @type {IpcInvokeEvent} */ event) => {
    const key = spaceKeyForMainFrame(event);
    if (key === null) {
      return { ok: false, message: "This page is not a Space." };
    }
    if (key !== selection.LOCAL_KEY) {
      return ctx.retryRemoteComputer(key);
    }
    const origin = ctx.localOrigin;
    if (typeof origin !== "string" || origin === "") {
      return { ok: false, message: "The Local Space is not running on this computer." };
    }
    let cookieName;
    let cookies;
    try {
      cookieName = ctx.sessionCookieName(origin);
      cookies = await session.defaultSession.cookies.get({ url: origin });
    } catch (error) {
      ctx.log("the Local Space session could not be read:", messageOf(error));
      return { ok: false, message: "This computer could not read the Local Space session." };
    }
    const cookie = cookies.find(
      (/** @type {{ name?: string, value?: string }} */ item) =>
        item.name === cookieName && item.value,
    );
    if (!cookie) return { ok: false, message: "Sign in to the Local Space first." };
    // The lookups above cross an await: the view can leave the Local Space and
    // the shell can follow a new origin while the request is in flight.
    if (spaceKeyForMainFrame(event) !== selection.LOCAL_KEY || ctx.localOrigin !== origin) {
      return { ok: false, message: "This page is no longer the Local Space." };
    }
    return ctx.retryLocalComputer(origin, cookie);
  });

  // The Local Space page asks whether this machine's own Computer is paired AND
  // online: a pairing record on disk is not connectivity. Only that page may
  // ask, and the answer never carries the token or the Computer id.
  ipcMain.handle(CHANNELS.localComputerStatus, (/** @type {IpcInvokeEvent} */ event) => {
    if (spaceKeyForMainFrame(event) !== selection.LOCAL_KEY) return null;
    return ctx.localComputerStatusForPage();
  });

  // Only a saved Space view may learn which paired Computer is this machine,
  // and only when the pairing names that same Space. The id lets its page avoid
  // mirroring the screen back to itself; the credential stays in the main process.
  ipcMain.handle(
    CHANNELS.localComputerId,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidateId) => {
      const key = spaceKeyForMainFrame(event);
      if (key === null) return null;
      const spaceUrl = ctx.spaceOriginFor(key);
      if (spaceUrl === null) return null;
      for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
        const id = file && localComputerId(ctx.binaryPath(), file, spaceUrl);
        if (id && (candidateId === undefined || candidateId === id)) return id;
      }
      return null;
    },
  );
}

module.exports = { registerComputerIpc };
